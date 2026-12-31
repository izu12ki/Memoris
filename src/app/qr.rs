//! QR コードを描く。中身には鍵が入るので、外のサービスには頼まない。
use qrcodegen::{QrCode, QrCodeEcc};
use rune::{Color, El, Shape, canvas};

/// 1 マスの大きさ。
const CELL: f32 = 4.0;
/// 周りに空けるマスの数。読み取りに要ると決まっている。
const MARGIN: i32 = 4;

/// 暗い画面でも読めるように、いつも白い地に黒で描く。長すぎて作れなければ None。
pub(super) fn view(code: &str, label: &str) -> Option<El> {
    let (side, bars) = bars(code)?;
    let shape = bars.into_iter().fold(Shape::new(), |shape, bar| shape.rect(bar, Color::BLACK));
    Some(canvas(shape).size(side, side).fill(Color::WHITE).label(label.to_owned()))
}

/// 全体の一辺と、黒い帯。横に続くマスは 1 本にして、間に隙間が見えないようにする。
fn bars(code: &str) -> Option<(f32, Vec<[f32; 4]>)> {
    let qr = QrCode::encode_text(code, QrCodeEcc::Medium).ok()?;
    let mut bars = vec![];
    for y in 0..qr.size() {
        let mut x = 0;
        while x < qr.size() {
            let start = x;
            while qr.get_module(x, y) {
                x += 1;
            }
            if x > start {
                let at = |n: i32| (n + MARGIN) as f32 * CELL;
                bars.push([at(start), at(y), (x - start) as f32 * CELL, CELL]);
            }
            x += 1;
        }
    }
    Some(((qr.size() + 2 * MARGIN) as f32 * CELL, bars))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_module_is_drawn_inside_a_quiet_zone() {
        let code = format!("memoris-sync:https://memoris.example.workers.dev#{}", "a1".repeat(32));
        let (side, bars) = bars(&code).unwrap();
        let qr = QrCode::encode_text(&code, QrCodeEcc::Medium).unwrap();
        assert_eq!(side, (qr.size() + 8) as f32 * CELL);
        for y in -MARGIN..qr.size() + MARGIN {
            for x in -MARGIN..qr.size() + MARGIN {
                let (cx, cy) = ((x + MARGIN) as f32 * CELL + 2.0, (y + MARGIN) as f32 * CELL + 2.0);
                let over =
                    bars.iter().filter(|[l, t, w, h]| (*l..l + w).contains(&cx) && (*t..t + h).contains(&cy));
                assert_eq!(over.count(), usize::from(qr.get_module(x, y)), "{x} {y}");
            }
        }
    }

    #[test]
    fn a_code_that_does_not_fit_is_not_drawn() {
        assert!(bars(&"a".repeat(3000)).is_none());
    }
}
