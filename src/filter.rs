//! Фильтр отправителей (whitelist).
//!
//! Правила для записей filter.senders:
//! - если запись содержит «@» — точное совпадение адреса из заголовка From
//!   (без учёта регистра);
//! - иначе — подстрока во всём заголовке From (имя или адрес, без учёта регистра).

use mailparse::{MailAddr, addrparse};

#[derive(Debug, Clone, Default)]
pub struct SenderFilter {
    /// Адреса для точного совпадения (в нижнем регистре).
    exact: Vec<String>,
    /// Подстроки заголовка From (в нижнем регистре).
    substrings: Vec<String>,
}

impl SenderFilter {
    pub fn new(senders: &[String]) -> SenderFilter {
        let mut exact = Vec::new();
        let mut substrings = Vec::new();
        for sender in senders {
            let trimmed = sender.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.contains('@') {
                exact.push(trimmed.to_lowercase());
            } else {
                substrings.push(trimmed.to_lowercase());
            }
        }
        SenderFilter { exact, substrings }
    }

    pub fn is_empty(&self) -> bool {
        self.exact.is_empty() && self.substrings.is_empty()
    }

    /// Проверить, подходит ли сырое значение заголовка From под whitelist.
    pub fn matches(&self, from_header: &str) -> bool {
        let header_lower = from_header.to_lowercase();
        if self
            .substrings
            .iter()
            .any(|needle| header_lower.contains(needle.as_str()))
        {
            return true;
        }
        if self.exact.is_empty() {
            return false;
        }
        // Точное совпадение требует разбора адресов из заголовка.
        let Ok(addresses) = addrparse(from_header) else {
            return false;
        };
        addresses.iter().any(|addr| match addr {
            MailAddr::Single(single) => self.contains_addr(&single.addr),
            MailAddr::Group(group) => group.addrs.iter().any(|single| self.contains_addr(&single.addr)),
        })
    }

    fn contains_addr(&self, addr: &str) -> bool {
        let addr_lower = addr.to_lowercase();
        self.exact.iter().any(|needle| *needle == addr_lower)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter(entries: &[&str]) -> SenderFilter {
        SenderFilter::new(&entries.iter().map(|entry| entry.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn exact_match_is_case_insensitive() {
        let f = filter(&["ivan@example.com"]);
        assert!(f.matches("Иван Иванов <ivan@example.com>"));
        assert!(f.matches("IVAN@EXAMPLE.COM"));
        assert!(f.matches("ivan@example.com"));
        assert!(!f.matches("petr@example.com"));
        // похожие адреса — не точное совпадение
        assert!(!f.matches("ivan2@example.com"));
        assert!(!f.matches("<ivan@example.com.evil.com>"));
    }

    #[test]
    fn exact_match_with_group_header() {
        let f = filter(&["b@example.com"]);
        assert!(f.matches("Team: a@example.com, b@example.com;"));
    }

    #[test]
    fn substring_match_in_name_or_address() {
        let f = filter(&["Рассылка", "mail.ru"]);
        assert!(f.matches("Новости дня — Рассылка <news@mail.ru>"));
        assert!(f.matches("Someone <someone@mail.ru>"));
        assert!(!f.matches("Someone <someone@other.org>"));
        assert!(!f.matches("Clean Header <clean@other.org>"));
    }

    #[test]
    fn empty_filter_matches_nothing() {
        let f = filter(&[]);
        assert!(f.is_empty());
        assert!(!f.matches("anyone@example.com"));
        assert!(!f.matches(""));
    }

    #[test]
    fn broken_from_header_does_not_panic() {
        let f = filter(&["someone@example.com", "name"]);
        // разбор адреса не удался, но подстрока «name» есть
        assert!(f.matches("some name <broken"));
        // подстроки нет — совпадения тоже нет
        assert!(!f.matches("??? <broken"));
    }

    #[test]
    fn entries_are_trimmed() {
        let f = filter(&["  ivan@example.com  "]);
        assert!(f.matches("Ivan <ivan@example.com>"));
    }
}