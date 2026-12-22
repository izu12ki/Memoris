//! いつ保存するか。入力が止まって 0.3 秒後、続いていても 2 秒に 1 回。
const PAUSE: f64 = 0.3;
const LONGEST: f64 = 2.0;

/// 時刻は秒。最初と最後の、まだ保存していない変更。
#[derive(Debug, Default)]
pub struct Autosave(Option<(f64, f64)>);

impl Autosave {
    pub fn changed(&mut self, now: f64) {
        let first = self.0.map_or(now, |(first, _)| first);
        self.0 = Some((first, now));
    }
    pub fn due_at(&self) -> Option<f64> {
        self.0.map(|(first, last)| (last + PAUSE).min(first + LONGEST))
    }
    pub fn saved(&mut self) {
        self.0 = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autosave_waits_for_a_pause_but_not_forever() {
        let mut a = Autosave::default();
        assert_eq!(a.due_at(), None);
        a.changed(0.0);
        assert_eq!(a.due_at(), Some(0.3));
        a.changed(1.0);
        assert_eq!(a.due_at(), Some(1.3));
        a.changed(1.9);
        assert_eq!(a.due_at(), Some(2.0));
        a.saved();
        assert_eq!(a.due_at(), None);
    }
}
