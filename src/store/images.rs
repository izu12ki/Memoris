//! メモに貼る画像のファイル。
use super::document::writing;
use jiff::civil::DateTime;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

/// 表示でき、同期もする画像の拡張子。
pub const IMAGE_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

/// 表示できる画像か。拡張子で決める。
pub fn is_image(path: &Path) -> bool {
    let known = |e: &OsStr| IMAGE_EXTENSIONS.iter().any(|k| e.eq_ignore_ascii_case(k));
    path.extension().is_some_and(known)
}

/// 貼り付けた画像を `folder` に置き、ファイル名を返す。名前の付け方は Obsidian に合わせる。
pub fn save_image(folder: &Path, now: DateTime, png: &[u8]) -> io::Result<String> {
    place(folder, &format!("Pasted image {}", now.strftime("%Y%m%d%H%M%S")), "png", png)
}

/// 画像のファイルを `folder` に写し、ファイル名を返す。もう `folder` にあれば、写さない。
pub fn copy_image(folder: &Path, file: &Path) -> io::Result<String> {
    let text = |s: Option<&OsStr>| s.unwrap_or_default().to_string_lossy().into_owned();
    if file.parent().is_some_and(|p| p == folder) {
        return Ok(text(file.file_name()));
    }
    place(folder, &text(file.file_stem()), &text(file.extension()), &fs::read(file)?)
}

/// 同じ名前があれば番号を付ける。あるファイルは書き換えない。
fn place(folder: &Path, stem: &str, extension: &str, bytes: &[u8]) -> io::Result<String> {
    fs::create_dir_all(folder)?;
    let mut n = 0;
    loop {
        let name = if n == 0 { format!("{stem}.{extension}") } else { format!("{stem} {n}.{extension}") };
        let path = folder.join(&name);
        // 同期が、同じ名前がないと確かめてから置くまでの間には作らない。大きい画像もあるので、書く間は持たない
        let created = {
            let _writing = writing();
            File::create_new(&path)
        };
        match created {
            Ok(mut file) => {
                let written = file.write_all(bytes);
                if written.is_err() {
                    // 今作った、書きかけのファイル。
                    let _ = fs::remove_file(&path);
                }
                return written.map(|()| name);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

/// 画像の横と縦。中身は読み込まず、ファイルの先頭だけを見る。画像でなければ None。
pub fn image_size(path: &Path) -> Option<[f32; 2]> {
    let size = read_size(&mut BufReader::new(File::open(path).ok()?))?;
    size.iter().all(|n| *n > 0).then(|| size.map(|n| n as f32))
}

fn read_size(file: &mut (impl Read + Seek)) -> Option<[u32; 2]> {
    let mut head = vec![];
    file.take(30).read_to_end(&mut head).ok()?;
    let little = |at: usize, len: usize| {
        let bytes = head.get(at..at + len)?;
        Some(bytes.iter().rev().fold(0, |n, b| n << 8 | u32::from(*b)))
    };
    let big = |at: usize| Some(u32::from_be_bytes(head.get(at..at + 4)?.try_into().ok()?));
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some([big(16)?, big(20)?]);
    }
    if head.starts_with(b"GIF8") {
        return Some([little(6, 2)?, little(8, 2)?]);
    }
    if head.starts_with(b"RIFF") && head.get(8..12)? == b"WEBP" {
        return match head.get(12..16)? {
            b"VP8X" => Some([little(24, 3)? + 1, little(27, 3)? + 1]),
            b"VP8L" => {
                let bits = little(21, 4)?;
                Some([(bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1])
            }
            b"VP8 " => Some([little(26, 2)? & 0x3fff, little(28, 2)? & 0x3fff]),
            _ => None,
        };
    }
    if !head.starts_with(b"\xff\xd8") {
        return None;
    }
    // JPEG は、大きさの書かれた区切りまで読み飛ばす。
    file.seek(SeekFrom::Start(2)).ok()?;
    loop {
        let mut mark = [0; 2];
        file.read_exact(&mut mark).ok()?;
        while mark[1] == 0xff {
            file.read_exact(&mut mark[1..]).ok()?;
        }
        let mut len = [0; 2];
        file.read_exact(&mut len).ok()?;
        match mark {
            [0xff, 0xc0..=0xcf] if ![0xc4, 0xc8, 0xcc].contains(&mark[1]) => {
                let mut size = [0; 5];
                file.read_exact(&mut size).ok()?;
                let pair = |at: usize| u32::from(u16::from_be_bytes([size[at], size[at + 1]]));
                return Some([pair(3), pair(1)]);
            }
            [0xff, _] => file.seek_relative(i64::from(u16::from_be_bytes(len)) - 2).ok()?,
            _ => return None,
        }
    }
}

/// 名前（小文字）から画像を引く一覧。隠しフォルダとリンクされたフォルダは見ない。
pub type ImageIndex = HashMap<String, Vec<PathBuf>>;

pub fn index_images(folder: &Path) -> ImageIndex {
    let mut index = ImageIndex::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let (path, Ok(kind)) = (entry.path(), entry.file_type()) else { continue };
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.starts_with('.') {
                continue;
            }
            if kind.is_dir() {
                folders.push(path);
            } else if is_image(&path) {
                index.entry(name).or_default().push(path);
            }
        }
    }
    index
}

/// `target` の画像。メモのあるフォルダから `root` まで順にたどって探す。
pub fn find_image(target: &str, note: &Path, root: Option<&Path>) -> Option<PathBuf> {
    let target = Path::new(target);
    if !is_image(target) {
        return None;
    }
    let folder = note.parent()?;
    let above = folder.ancestors().skip(1).take_while(|a| root.is_some_and(|r| a.starts_with(r)));
    std::iter::once(folder).chain(above).map(|f| f.join(target)).find(|p| p.is_file())
}

/// 一覧の中の、同じ名前の画像。いくつかあれば、メモにいちばん近いもの。
pub fn nearest_image(index: &ImageIndex, target: &str, note: &Path) -> Option<PathBuf> {
    let target = Path::new(&target.to_lowercase()).to_owned();
    let found = index.get(target.file_name()?.to_str()?)?;
    let ends = |p: &&PathBuf| Path::new(&p.to_string_lossy().to_lowercase()).ends_with(&target);
    let shared = |p: &&PathBuf| p.components().zip(note.components()).take_while(|(a, b)| a == b).count();
    found.iter().filter(ends).max_by_key(shared).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_never_replace_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let now = DateTime::constant(2026, 12, 23, 1, 2, 3, 0);
        assert_eq!(save_image(dir.path(), now, b"a").unwrap(), "Pasted image 20261223010203.png");
        assert_eq!(save_image(dir.path(), now, b"b").unwrap(), "Pasted image 20261223010203 1.png");
        assert_eq!(fs::read(dir.path().join("Pasted image 20261223010203.png")).unwrap(), b"a");

        let other = tempfile::tempdir().unwrap();
        let gif = other.path().join("動き.gif");
        fs::write(&gif, b"g").unwrap();
        assert_eq!(copy_image(dir.path(), &gif).unwrap(), "動き.gif");
        assert_eq!(copy_image(dir.path(), &gif).unwrap(), "動き 1.gif");
        assert_eq!(copy_image(other.path(), &gif).unwrap(), "動き.gif", "同じフォルダなら写さない");
    }

    #[test]
    fn sizes_are_read_from_the_head_of_a_file() {
        let read = |bytes: &[u8]| read_size(&mut io::Cursor::new(bytes));
        assert_eq!(read(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x0b\x40\0\0\x07\x08"), Some([2880, 1800]));
        assert_eq!(read(b"GIF89a\x2c\x01\xc8\x00"), Some([300, 200]));
        let webp = |kind: &[u8], rest: &[u8]| {
            read(&[b"RIFF\0\0\0\0WEBP".as_slice(), kind, b"\0\0\0\0", rest].concat())
        };
        assert_eq!(webp(b"VP8X", b"\0\0\0\0\x2b\x01\0\xc7\0\0"), Some([300, 200]));
        assert_eq!(webp(b"VP8L", b"\x2f\x2b\xc1\x31\x00"), Some([300, 200]));
        assert_eq!(webp(b"VP8 ", b"\0\0\0\x9d\x01\x2a\x2c\x01\xc8\0"), Some([300, 200]));
        let jpeg = b"\xff\xd8\xff\xe0\0\x04ab\xff\xc4\0\x02\xff\xff\xc2\0\x0b\x08\0\xc8\x01\x2c";
        assert_eq!(read(jpeg), Some([300, 200]));
        for broken in [b"".as_slice(), b"text", b"\x89PNG\r\n\x1a\n", b"\xff\xd8\xff\xe0\0\0", b"\xff\xd8ab"]
        {
            assert_eq!(read(broken), None);
        }
    }

    #[test]
    fn finds_images_near_the_note_first() {
        let dir = tempfile::tempdir().unwrap();
        let at = |p: &str| dir.path().join(p);
        for p in
            ["root.png", "a/img/x.png", "a/b/near.png", "z/far.PNG", "z/same.png", "a/c/same.png", ".t/h.png"]
        {
            fs::create_dir_all(at(p).parent().unwrap()).unwrap();
            fs::write(at(p), "").unwrap();
        }
        let note = at("a/b/n.md");
        let find = |t: &str| find_image(t, &note, Some(dir.path()));
        assert_eq!(find("near.png"), Some(at("a/b/near.png")));
        assert_eq!(find("img/x.png"), Some(at("a/img/x.png")));
        assert_eq!(find("root.png"), Some(at("root.png")));
        assert_eq!(find("../../z/far.png").is_some(), cfg!(any(target_os = "macos", windows)));
        assert_eq!(find("same.png"), None);
        assert_eq!(find("n.md"), None);
        assert_eq!(find("https://example.com/a.png"), None);
        let index = index_images(dir.path());
        let near = |t: &str| nearest_image(&index, t, &note);
        assert_eq!(near("same.png"), Some(at("a/c/same.png")));
        assert_eq!(near("Far.png"), Some(at("z/far.PNG")));
        assert_eq!(near("z/same.png"), Some(at("z/same.png")));
        assert_eq!(near("h.png"), None);
    }
}
