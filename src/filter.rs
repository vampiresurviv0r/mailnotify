//! Фильтр отправителей (whitelist или blacklist).
//!
//! Правила для записей filter.senders:
//! - запись с «@» (или разборная как адрес, напр. «Иван <addr@x.ru>») —
//!   точное совпадение адреса из заголовка From (без учёта регистра);
//! - запись со списком адресов через запятую («a@x.ru, b@y.ru») — каждое
//!   имя становится отдельным точным правилом (R4);
//! - иначе — подстрока во всём заголовке From (имя или адрес, без учёта регистра).
//!
//! Режим (filter.mode):
//! - whitelist — уведомлять только о совпавших отправителях;
//! - blacklist — уведомлять обо всех, КРОМЕ совпавших (пустой список =
//!   уведомлять обо всех).
//!
//! Внимание: подстрочные правила в blacklist вырезают целые категории
//! отправителей (напр. «Рассылка») — используйте точные адреса.

use mailparse::{MailAddr, addrparse};

use crate::config::FilterMode;

#[derive(Debug, Clone)]
pub struct SenderFilter {
    /// Адреса для точного совпадения (в нижнем регистре).
    exact: Vec<String>,
    /// Подстроки заголовка From (в нижнем регистре).
    substrings: Vec<String>,
    /// Режим фильтрации.
    mode: FilterMode,
}

impl SenderFilter {
    pub fn new(senders: &[String], mode: FilterMode) -> SenderFilter {
        let mut exact = Vec::new();
        let mut substrings = Vec::new();
        for sender in senders {
            let trimmed = sender.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.contains('@') {
                // Запись может быть списком адресов через запятую
                // («a@x.ru, b@y.ru»): каждое имя — отдельное точное правило
                // (R4), иначе весь список становился бы бессмысленной точной
                // строкой. Одиночная запись («Иван <addr@x.ru>») — частный
                // случай списка из одного элемента: разбирается как адрес,
                // а не как вся строка.
                for part in trimmed.split(',') {
                    let part = part.trim();
                    if part.is_empty() {
                        continue;
                    }
                    if part.contains('@') {
                        let addr = parse_single_addr(part).unwrap_or_else(|| part.to_string());
                        exact.push(addr.to_lowercase());
                    } else {
                        // Часть списка без «@» — подстрочное правило (F4):
                        // точным она не матчилась бы и молча терялась бы.
                        substrings.push(part.to_lowercase());
                    }
                }
            } else {
                substrings.push(trimmed.to_lowercase());
            }
        }
        SenderFilter {
            exact,
            substrings,
            mode,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.exact.is_empty() && self.substrings.is_empty()
    }

    pub fn mode(&self) -> FilterMode {
        self.mode
    }

    /// Подходит ли отправитель для уведомления с учётом режима.
    ///
    /// - whitelist: да, если отправитель совпал со списком;
    /// - blacklist: да, если отправитель НЕ совпал со списком.
    pub fn matches(&self, from_header: &str) -> bool {
        let listed = self.is_listed(from_header);
        match self.mode {
            FilterMode::Whitelist => listed,
            FilterMode::Blacklist => !listed,
        }
    }

    /// Есть ли отправитель в списке (точное совпадение или подстрока).
    fn is_listed(&self, from_header: &str) -> bool {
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

/// Разобрать строку правила как один адрес; None — если это не разборный адрес.
fn parse_single_addr(entry: &str) -> Option<String> {
    let Ok(addresses) = addrparse(entry) else {
        return None;
    };
    match addresses.as_slice() {
        [MailAddr::Single(single)] if !single.addr.trim().is_empty() => Some(single.addr.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter(entries: &[&str]) -> SenderFilter {
        SenderFilter::new(
            &entries.iter().map(|entry| entry.to_string()).collect::<Vec<_>>(),
            FilterMode::Whitelist,
        )
    }

    fn blacklist(entries: &[&str]) -> SenderFilter {
        SenderFilter::new(
            &entries.iter().map(|entry| entry.to_string()).collect::<Vec<_>>(),
            FilterMode::Blacklist,
        )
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
    fn entry_with_name_and_address_matches_by_address() {
        // запись «Иван <addr@x.ru>» должна матчиться по адресу, а не быть
        // бессмысленной точной строкой (пункт 17 ревью).
        let f = filter(&["Иван <ivan@example.com>"]);
        assert!(f.matches("Иван Петров <ivan@example.com>"));
        assert!(f.matches("ivan@example.com"));
        assert!(!f.matches("petr@example.com"));
    }

    #[test]
    fn empty_filter_matches_nothing_in_whitelist() {
        let f = filter(&[]);
        assert!(f.is_empty());
        assert!(!f.matches("anyone@example.com"));
        assert!(!f.matches(""));
    }

    #[test]
    fn empty_blacklist_matches_everyone() {
        // пустой blacklist — уведомлять обо всех (пункт 18 ревью).
        let f = blacklist(&[]);
        assert!(f.is_empty());
        assert!(f.matches("anyone@example.com"));
        assert!(f.matches(""));
    }

    #[test]
    fn blacklist_inverts_whitelist() {
        let f = blacklist(&["spam@example.com"]);
        assert!(!f.matches("spam@example.com"));
        assert!(f.matches("friend@example.com"));
        // подстрока в blacklist вырезает категорию
        let f = blacklist(&["Рассылка"]);
        assert!(!f.matches("Новости — Рассылка <news@mail.ru>"));
        assert!(f.matches("Личное письмо <friend@mail.ru>"));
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

    #[test]
    fn blacklist_entry_with_name_matches_by_address() {
        // Запись «Иван <addr@x.ru>» в blacklist вырезает по адресу
        // (пункт 17 ревью), а не превращается в бессмысленную точную строку.
        let f = blacklist(&["Иван <ivan@example.com>"]);
        assert!(!f.matches("Иван Петров <ivan@example.com>"));
        assert!(!f.matches("ivan@example.com"));
        assert!(f.matches("petr@example.com"));
    }

    #[test]
    fn empty_entries_are_skipped_in_both_modes() {
        // Пустые/пробельные записи игнорируются: правило не создаётся.
        let f = filter(&["", "   ", "\t"]);
        assert!(f.is_empty());
        assert!(!f.matches("ivan@example.com")); // whitelist: ничего не матчится
        let f = blacklist(&["", "  "]);
        assert!(f.is_empty());
        assert!(f.matches("ivan@example.com")); // blacklist: все, кроме списка
        // Валидные записи рядом с пустыми продолжают работать.
        let f = filter(&["", "spam@example.com", ""]);
        assert!(f.matches("spam@example.com"));
        assert!(!f.matches("clean@example.com"));
    }

    #[test]
    fn blacklist_substring_rules_cut_categories() {
        // Подстрочные правила в blacklist вырезают категорию (в т.ч. по части
        // адреса), точные — конкретный отправитель.
        let f = blacklist(&["mail.ru"]);
        assert!(!f.matches("Someone <someone@mail.ru>"));
        assert!(f.matches("Someone <someone@other.org>"));
        // Точное + подстрочное в одном blacklist.
        let f = blacklist(&["spam@example.com", "Рассылка"]);
        assert!(!f.matches("spam@example.com"));
        assert!(!f.matches("Новости — Рассылка <news@mail.ru>"));
        assert!(f.matches("Личное письмо <friend@example.org>"));
    }
}