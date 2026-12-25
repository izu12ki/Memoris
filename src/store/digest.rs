//! 文章の要約。ある語が「絶対にない」ことを、ファイルを開かずに言うために使う。

/// 含まれる文字の並びに印を付けた、ビットの表。元の文章の 1/10 ほどの大きさ。
#[derive(Debug)]
pub(super) struct Digest(Box<[u64]>);

/// 表のビット数は、文章のバイト数の 3/4。これより減らすと、開かずに済むメモが減る。
const fn bits(bytes: usize) -> usize {
    bytes / 4 * 3
}

impl Digest {
    /// `folded` と、`may_contain` に渡す語は、どちらも小文字にそろえておく。
    pub fn new(folded: &str) -> Digest {
        let mut table = vec![0; bits(folded.len()).div_ceil(64)].into_boxed_slice();
        if !table.is_empty() {
            grams(folded, |gram| {
                let (word, bit) = place(gram, table.len());
                table[word] |= bit;
                true
            });
        }
        Digest(table)
    }

    /// false なら、絶対に含まない。true でも、含むとは限らない。
    pub fn may_contain(&self, word: &str) -> bool {
        // 表がないほど短い文章は、調べずに開く。
        self.0.is_empty()
            || grams(word, |gram| {
                let (word, bit) = place(gram, self.0.len());
                self.0[word] & bit != 0
            })
    }

    /// 使っているメモリ。
    pub fn size(&self) -> usize {
        size_of_val(&*self.0)
    }
}

/// 文字の並びを順に渡す。`each` が false を返したら、やめて false。
/// 英数字は種類が少なく、2 文字の並びはどのメモにもあるので、3 文字ずつ見る。それ以外は 1 文字と 2 文字ずつ見る。
/// 並びは前後の文字によらず決まるので、語の並びは、その語を含む文章に必ずある。
fn grams(text: &str, mut each: impl FnMut(u64) -> bool) -> bool {
    let (mut before, mut last) = (None, None);
    for c in text.chars() {
        let now = u64::from(u32::from(c));
        let go = match (before, last) {
            _ if !c.is_ascii() => each(now) && last.is_none_or(|last| each(last << 21 | now)),
            (_, Some(last)) if last >= 0x80 => each(last << 21 | now),
            (Some(before), Some(last)) if before < 0x80 => each(before << 42 | last << 21 | now),
            _ => true,
        };
        if !go {
            return false;
        }
        (before, last) = (last, Some(now));
    }
    true
}

/// 表の中の、何番目の数のどのビットか。
fn place(gram: u64, len: usize) -> (usize, u64) {
    let hash = gram.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let hash = (hash ^ hash >> 32).wrapping_mul(0xd6e8_feb8_6659_fd93);
    // 上の 32 ビットで場所を、下のビットでその中の位置を選ぶ。
    (((hash >> 32) as usize * len) >> 32, 1 << (hash & 63))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "鍵は机の上。the key is on the desk\n2 行目 é ß 🔑🔑 end";

    #[test]
    fn every_part_of_the_text_may_be_there() {
        let digest = Digest::new(TEXT);
        let at: Vec<usize> = TEXT.char_indices().map(|(i, _)| i).chain([TEXT.len()]).collect();
        for (n, &from) in at.iter().enumerate() {
            for &to in &at[n..] {
                assert!(digest.may_contain(&TEXT[from..to]), "{:?}", &TEXT[from..to]);
            }
        }
    }

    #[test]
    fn most_absent_words_are_ruled_out() {
        // 1 つの語は、たまたま「あるかもしれない」になることがあるので、割合で見る。
        let digest = Digest::new(&TEXT.repeat(20));
        let absent = ["窓", "検索", "どこにもない", "机は", "上の", "zebra", "keys", "desks", "🔒", "行目の"];
        let ruled_out = absent.iter().filter(|w| !digest.may_contain(w)).count();
        assert!(ruled_out >= 8, "{ruled_out}");
    }

    #[test]
    fn short_ascii_words_are_never_ruled_out() {
        assert!(Digest::new("abc").may_contain("zz"));
    }

    #[test]
    fn a_digest_is_much_smaller_than_the_text() {
        let text = TEXT.repeat(100);
        assert!((1..=text.len() / 8).contains(&Digest::new(&text).size()));
        assert_eq!(Digest::new("").size(), 0);
    }
}
