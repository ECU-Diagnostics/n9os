//! Чистая логика расписания пробуждений: владелец -> время (мс unix UTC).
//! Без ввода-вывода, чтобы всё проверялось тестами.

use std::collections::BTreeMap;

pub const MAX_OWNERS: usize = 16;
pub const MAX_OWNER_LEN: usize = 64;
/// Дальше этого срока (10 лет) время считаем ошибкой клиента.
pub const MAX_AHEAD_MS: i64 = 10 * 365 * 86_400 * 1000;
/// Просроченное больше чем на это время при установке игнорируется (клиент ошибся/часы переведены).
pub const MAX_PAST_MS: i64 = 60_000;

#[derive(Debug, PartialEq, Eq)]
pub enum SetError {
    BadOwner,
    TooManyOwners,
    OutOfRange,
}

impl std::fmt::Display for SetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SetError::BadOwner => "имя владельца: 1..64 символа из [A-Za-z0-9._:-]",
            SetError::TooManyOwners => "слишком много владельцев (максимум 16)",
            SetError::OutOfRange => "время вне допустимого диапазона",
        })
    }
}

#[derive(Default, Debug)]
pub struct Schedule {
    slots: BTreeMap<String, i64>,
}

impl Schedule {
    pub fn valid_owner(o: &str) -> bool {
        !o.is_empty() && o.len() <= MAX_OWNER_LEN && o.chars().all(|c| c.is_ascii_alphanumeric() || "._:-".contains(c))
    }

    /// when_ms == 0 — снять. Иначе поставить (заменяет прежнее время владельца).
    pub fn set(&mut self, owner: &str, when_ms: i64, now_ms: i64) -> Result<(), SetError> {
        if !Self::valid_owner(owner) {
            return Err(SetError::BadOwner);
        }
        if when_ms == 0 {
            self.slots.remove(owner);
            return Ok(());
        }
        if when_ms < now_ms - MAX_PAST_MS || when_ms > now_ms + MAX_AHEAD_MS {
            return Err(SetError::OutOfRange);
        }
        if !self.slots.contains_key(owner) && self.slots.len() >= MAX_OWNERS {
            return Err(SetError::TooManyOwners);
        }
        self.slots.insert(owner.to_string(), when_ms);
        Ok(())
    }

    pub fn clear(&mut self, owner: &str) -> bool {
        self.slots.remove(owner).is_some()
    }

    /// Ближайшее время (мс), 0 — нет.
    pub fn next(&self) -> i64 {
        self.slots.values().copied().min().unwrap_or(0)
    }

    pub fn list(&self) -> Vec<(String, i64)> {
        self.slots.iter().map(|(k, v)| (k.clone(), *v)).collect()
    }

    /// Снять и вернуть всё, что наступило к now_ms (включительно).
    pub fn take_due(&mut self, now_ms: i64) -> Vec<(String, i64)> {
        let due: Vec<_> = self.slots.iter().filter(|(_, &t)| t <= now_ms).map(|(k, &t)| (k.clone(), t)).collect();
        for (k, _) in &due {
            self.slots.remove(k);
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const NOW: i64 = 1_800_000_000_000;

    #[test]
    fn set_replace_clear() {
        let mut s = Schedule::default();
        assert_eq!(s.next(), 0);
        s.set("n9-clock", NOW + 5000, NOW).unwrap();
        s.set("other", NOW + 1000, NOW).unwrap();
        assert_eq!(s.next(), NOW + 1000);
        s.set("other", NOW + 9000, NOW).unwrap();
        assert_eq!(s.next(), NOW + 5000);
        s.set("n9-clock", 0, NOW).unwrap();
        assert_eq!(s.next(), NOW + 9000);
        assert!(s.clear("other"));
        assert!(!s.clear("other"));
        assert_eq!(s.next(), 0);
    }

    #[test]
    fn validation() {
        let mut s = Schedule::default();
        assert_eq!(s.set("", NOW + 1, NOW), Err(SetError::BadOwner));
        assert_eq!(s.set("a b", NOW + 1, NOW), Err(SetError::BadOwner));
        assert_eq!(s.set(&"x".repeat(65), NOW + 1, NOW), Err(SetError::BadOwner));
        assert_eq!(s.set("a", -5, NOW), Err(SetError::OutOfRange));
        assert_eq!(s.set("a", NOW - MAX_PAST_MS - 1, NOW), Err(SetError::OutOfRange));
        assert_eq!(s.set("a", NOW + MAX_AHEAD_MS + 1, NOW), Err(SetError::OutOfRange));
        assert!(s.set("a", NOW - MAX_PAST_MS, NOW).is_ok());
        assert_eq!(s.list().len(), 1);
    }

    #[test]
    fn owner_limit_but_replace_allowed() {
        let mut s = Schedule::default();
        for i in 0..MAX_OWNERS {
            s.set(&format!("o{i}"), NOW + 1000 + i as i64, NOW).unwrap();
        }
        assert_eq!(s.set("extra", NOW + 1, NOW), Err(SetError::TooManyOwners));
        assert!(s.set("o3", NOW + 77, NOW).is_ok());
        assert_eq!(s.next(), NOW + 77);
    }

    #[test]
    fn take_due_removes_only_due() {
        let mut s = Schedule::default();
        s.set("a", NOW + 1000, NOW).unwrap();
        s.set("b", NOW + 2000, NOW).unwrap();
        s.set("c", NOW + 3000, NOW).unwrap();
        let d = s.take_due(NOW + 2000);
        assert_eq!(d, vec![("a".into(), NOW + 1000), ("b".into(), NOW + 2000)]);
        assert_eq!(s.next(), NOW + 3000);
        assert!(s.take_due(NOW).is_empty());
    }
}
