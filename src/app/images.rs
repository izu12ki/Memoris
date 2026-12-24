//! 本文の画像。見つけて読み込み、貼り付けたものを保存する。
use super::state::{Notice, State, now};
use crate::markdown::Embed;
use crate::store::{self, ImageIndex};
use rune::{
    ClipboardContent, Color, CopyImageError, El, Image, ImageCache, ImageLimits, IntersectionSpec, Latest,
    PointerPress, PopupItem, PopupMenu, SurfaceFit, Tx, Waker, el, row,
};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 読み込む高さと幅の上限。大きな画像は、見えている幅まで縮めて持つ。
const MAX_H: f32 = 4000.0;
const MAX_W: f32 = 1600.0;
/// 読み込む幅の刻み。ウィンドウの幅を少し変えただけでは、読み直さない。
const STEP: f32 = 160.0;
const SCALE: f32 = 2.0;
/// 全部のコマを持つとこれを超える GIF は、少しずつ読みながら動かす。
const STREAM_OVER: u64 = 8 * 1024 * 1024;

/// 画面の外でも、この幅の中にあれば読み込んでおく。スクロールしたときに、待たずに見える。
const AHEAD: f32 = 300.0;

/// 本文に描く画像。`image` は、画面から遠い間は None。
pub(super) struct Picture {
    path: PathBuf,
    size: [f32; 2],
    image: Option<Image>,
}

/// `width` の幅で読み込んだ画像。広げたときは `next` を読み込み、終わるまで前の画像を見せる。
struct Loaded {
    width: f32,
    image: Image,
    next: Option<(f32, Image)>,
    /// 読み終わったことを、もう画面に反映したか。頼んですぐに終わることもあるので、数では見分けない。
    settled: bool,
}

impl Loaded {
    fn is_loading(&self) -> bool {
        is_loading(self.next.as_ref().map_or(&self.image, |(_, image)| image))
    }
}

#[derive(Default)]
pub struct Images {
    waker: Option<Waker>,
    /// 画像のないメモでは作らない。
    cache: OnceCell<ImageCache>,
    /// 画面の近くにある画像だけ。離れたら捨てる。
    loaded: RefCell<HashMap<PathBuf, Loaded>>,
    /// 横と縦。読めないファイルは None。
    sizes: RefCell<HashMap<PathBuf, Option<[f32; 2]>>>,
    /// 画面の近くにある埋め込みの番号。
    near: RefCell<HashSet<usize>>,
    /// 埋め込みごとの、見えている幅。`STEP` で切り上げる。
    widths: HashMap<usize, f32>,
    /// 書かれた場所から、見つけたファイル。描くたびに探さない。
    places: RefCell<HashMap<String, Option<PathBuf>>>,
    index: Option<ImageIndex>,
    /// 近くにない画像があり、フォルダ全体の一覧が要る。
    wanted: Cell<bool>,
    listing: Latest<ImageIndex>,
    /// コピーするために、元の大きさで読み込んでいる画像。
    copying: Option<Image>,
}

impl Images {
    pub(super) fn set_waker(&mut self, waker: Waker) {
        self.listing.set_waker(waker.clone());
        self.waker = Some(waker);
    }
    fn cache(&self) -> &ImageCache {
        let waker = || self.waker.clone().unwrap_or_else(|| Arc::new(|| {}));
        self.cache.get_or_init(|| ImageCache::new(waker()))
    }
    fn load(&self, path: &Path, width: f32) -> Image {
        let limits = ImageLimits::new().with_stream_animations_over(STREAM_OVER);
        self.cache().file_resized_with_limits(path, [width, MAX_H], SCALE, SurfaceFit::Fit, limits)
    }
    /// 探し直し、読み直す。
    pub(super) fn forget(&mut self) {
        self.loaded.take();
        self.places.take();
        self.sizes.take();
        self.index = None;
    }
}

impl State {
    /// 読み込んだ画像。
    pub fn shown_images(&self) -> Vec<Image> {
        self.images.loaded.borrow().values().map(|l| l.image.clone()).collect()
    }

    /// 描ける画像の場所と大きさ。Web の画像、ないもの、読めないものは None。
    pub(super) fn image_file(&self, embed: &Embed) -> Option<(PathBuf, [f32; 2])> {
        let images = &self.images;
        let known = images.places.borrow().get(&embed.target).cloned();
        let path = known.unwrap_or_else(|| {
            let found = self.find_image(&embed.target);
            images.places.borrow_mut().insert(embed.target.clone(), found.clone());
            found
        })?;
        let mut sizes = images.sizes.borrow_mut();
        let size = *sizes.entry(path.clone()).or_insert_with(|| store::image_size(&path));
        Some((path, size?))
    }

    /// 本文に描く画像を、埋め込みと同じ順に返す。画面の近くのものだけを読み込み、ほかは捨てる。
    pub(super) fn pictures(&self, embeds: &[Embed]) -> Vec<Option<Picture>> {
        let images = &self.images;
        let files: Vec<_> = embeds.iter().map(|e| self.image_file(e)).collect();
        let mut near = images.near.borrow_mut();
        near.retain(|n| files.get(*n).is_some_and(Option::is_some));
        let mut loaded = images.loaded.borrow_mut();
        let mut wanted: HashMap<&PathBuf, f32> = HashMap::new();
        for n in near.iter() {
            if let (Some((path, _)), Some(width)) = (&files[*n], images.widths.get(n)) {
                let widest = wanted.entry(path).or_default();
                *widest = widest.max(*width);
            }
        }
        loaded.retain(|path, _| wanted.contains_key(path));
        for (path, width) in wanted {
            let Some(l) = loaded.get_mut(path) else {
                let image = images.load(path, width);
                loaded.insert(path.clone(), Loaded { width, image, next: None, settled: false });
                continue;
            };
            if width > l.next.as_ref().map_or(l.width, |(w, _)| *w) {
                l.next = Some((width, images.load(path, width)));
                l.settled = false;
            }
        }
        let picture = |(n, file): (usize, Option<(PathBuf, [f32; 2])>)| {
            let (path, size) = file?;
            let image = loaded.get(&path).filter(|_| near.contains(&n)).map(|l| l.image.clone());
            Some(Picture { path, size, image })
        };
        files.into_iter().enumerate().map(picture).collect()
    }

    /// 読み込みが終わったものがあれば true。
    pub(super) fn images_arrived(&mut self) -> bool {
        let images = &mut self.images;
        let mut arrived = false;
        for (path, l) in images.loaded.get_mut().iter_mut().filter(|(_, l)| !l.settled && !l.is_loading()) {
            (arrived, l.settled) = (true, true);
            if let Some((width, image)) = l.next.take() {
                (l.width, l.image) = (width, image);
            }
            // 読めなければ文に戻す。写真の向きなどで、先頭に書かれた大きさと違うこともある。
            images.sizes.get_mut().insert(path.clone(), l.image.intrinsic_size());
        }
        arrived
    }

    /// 画面には縮めたものを出しているので、元の大きさで読み直してからコピーする。GIF は最初のコマ。
    fn copy_image(&mut self, path: &Path) {
        let limits = ImageLimits::new().with_first_frame_only(true).with_mips(false);
        self.images.copying = Some(self.images.cache().file_with_limits(path, MAX_W, 1.0, limits));
        self.stirred();
    }

    /// 読み終わっていれば、クリップボードに入れる。知らせを出したら true。
    pub(super) fn finish_copying_image(&mut self, tx: &mut Tx) -> bool {
        let Some(image) = self.images.copying.take_if(|image| !is_loading(image)) else { return false };
        if let Some(e) = image.error() {
            self.notice = Some(Notice::ImageNotCopied(e.to_string()));
            return true;
        }
        tx.copy_image_then(&image, |s: &mut State, result, _| match result {
            Ok(()) | Err(CopyImageError::Superseded) => {}
            Err(e) => s.notice = Some(Notice::ImageNotCopied(e.to_string())),
        });
        false
    }

    fn find_image(&self, target: &str) -> Option<PathBuf> {
        let note = &self.doc.as_ref()?.path;
        if target.contains("://") {
            return None;
        }
        store::find_image(target, note, self.config.folder.as_deref()).or_else(|| {
            let index = self.images.index.as_ref();
            self.images.wanted.set(index.is_none() && store::is_image(target.as_ref()));
            store::nearest_image(index?, target, note)
        })
    }

    /// 要るときだけ、別のスレッドで一覧を作る。届いていれば true。
    pub(super) fn list_images(&mut self) -> bool {
        if self.images.wanted.take()
            && let Some(folder) = self.config.folder.clone()
        {
            self.images.listing.request_opt(folder, |folder| Some(store::index_images(&folder)));
        }
        let Some(index) = self.images.listing.take() else { return false };
        self.images.index = Some(index);
        self.images.places.borrow_mut().retain(|_, found| found.is_some());
        true
    }

    /// 貼り付ける画像があれば、メモと同じフォルダに保存し、埋め込む文を返す。
    pub(super) fn paste_image(&mut self, content: &ClipboardContent) -> Option<String> {
        let folder = self.doc.as_ref()?.path.parent()?.to_owned();
        let files = content.files();
        let names: io::Result<Vec<String>> = if !files.is_empty() {
            if !files.iter().all(|f| store::is_image(f)) {
                return None;
            }
            files.iter().map(|f| store::copy_image(&folder, f)).collect()
        } else {
            // 表計算のアプリなどは、文字と一緒に、その見た目の画像も渡す。
            let text = content.text().trim();
            let only_url = text.starts_with("http") && !text.contains(char::is_whitespace);
            let image = content.image().filter(|_| text.is_empty() || only_url)?;
            store::save_image(&folder, now(), image.png()).map(|name| vec![name])
        };
        match names {
            Ok(names) => {
                self.images.forget();
                let embeds = names.iter().map(|name| match name.contains(['[', ']', '|', '#', '^']) {
                    true => format!("![](<{name}>)"),
                    false => format!("![[{name}]]"),
                });
                Some(embeds.collect::<Vec<_>>().join("\n"))
            }
            Err(e) => {
                self.notice = Some(Notice::ImageFailed(e.to_string()));
                Some(String::new())
            }
        }
    }
}

fn is_loading(image: &Image) -> bool {
    !image.is_ready() && image.error().is_none()
}

/// 押すと、埋め込みの文を編集できる。読み込む前も同じ大きさの場所を取り、下の行を動かさない。
pub(super) fn picture(picture: &Picture, embed: &Embed, n: usize, last: bool, blank: Color) -> El {
    let [w, h] = picture.size;
    let at = embed.range.end;
    let path = picture.path.clone();
    let ahead = IntersectionSpec::new().root("page").root_margin([AHEAD, 0.0, AHEAD, 0.0]);
    // 行いっぱいに引き伸ばされないよう、入れ物に入れる。
    let mut shown = el()
        .key(format!("image-{n}"))
        .w(embed.width.unwrap_or(w))
        .max_w_full()
        .aspect_ratio(w / h)
        .radius(4.0)
        .on_intersection(ahead, move |s: &mut State, entry, _| {
            let near = s.images.near.get_mut();
            if entry.is_intersecting {
                near.insert(n)
            } else {
                near.remove(&n)
            };
        })
        .on_layout_tx(move |s: &mut State, [_, _, w, _], tx: &mut Tx| {
            let width = (w / STEP).ceil().clamp(1.0, MAX_W / STEP) * STEP;
            if s.images.widths.insert(n, width) == Some(width) {
                tx.live_only();
            }
        })
        .role("img")
        .label(embed.target.clone())
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.leave_table();
            s.edit.finish_composition();
            s.edit.set_caret(at.min(s.edit.text.len()));
            s.stirred();
            tx.focus("editor", false);
        })
        .on_secondary_press(move |s: &mut State, press: PointerPress, tx: &mut Tx| {
            let menu = PopupMenu::new().item(PopupItem::new("copy-image", s.words().copy_image));
            let path = path.clone();
            tx.popup_menu(menu, press, move |s: &mut State, picked, _| {
                if picked == Some("copy-image") {
                    s.copy_image(&path);
                }
            });
        });
    shown = match &picture.image {
        Some(image) if image.is_ready() => shown.pixels(image.pixels()),
        _ => shown.fill(blank),
    };
    let line = row().w_full().py(4.0).child(shown);
    if !last {
        return line;
    }
    line.on_layout(|s: &mut State, r| s.tables.bottom = r[1] + r[3])
}
