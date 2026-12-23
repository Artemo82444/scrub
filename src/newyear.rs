//! Новогодний виджет: обратный отсчёт до Нового года по локальным часам ПК,
//! ёлка с гирляндами и салют 31 декабря и 1 января. Полностью офлайн:
//! никаких сетевых запросов и изменений в системе.

use crate::extras::LocalDateTime;

/// Фаза новогоднего виджета для текущей локальной даты.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewYearPhase {
    /// Обычный день: до Нового года осталось `days` дней.
    Countdown(u32),
    /// 31 декабря: Новый год уже завтра.
    Eve,
    /// 1 января: Новый год наступил.
    Holiday,
}

impl NewYearPhase {
    /// Определяет фазу по локальной дате с системных часов.
    pub fn from_date(dt: &LocalDateTime) -> Self {
        if dt.month == 1 && dt.day == 1 {
            Self::Holiday
        } else if dt.month == 12 && dt.day == 31 {
            Self::Eve
        } else {
            Self::Countdown(days_until_new_year(dt))
        }
    }

    /// Праздничный режим с салютом: 31 декабря и 1 января.
    pub fn is_holiday(self) -> bool {
        matches!(self, Self::Eve | Self::Holiday)
    }

    /// Сколько дней осталось до Нового года (0 — праздник уже наступил).
    pub fn days(self) -> u32 {
        match self {
            Self::Countdown(days) => days,
            Self::Eve => 1,
            Self::Holiday => 0,
        }
    }
}

/// Високосный ли год по григорианскому календарю.
pub fn is_leap_year(year: u16) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

/// Число дней в году (365 или 366).
pub fn days_in_year(year: u16) -> u32 {
    if is_leap_year(year) { 366 } else { 365 }
}

/// Порядковый номер дня в году (1 января — 1).
pub fn day_of_year(dt: &LocalDateTime) -> u32 {
    const DAYS_BEFORE_MONTH: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let month = dt.month.clamp(1, 12) as usize;
    let mut day = DAYS_BEFORE_MONTH[month - 1] + dt.day.max(1) as u32;
    if month > 2 && is_leap_year(dt.year) {
        day += 1;
    }
    day.min(days_in_year(dt.year))
}

/// Сколько дней осталось до ближайшего 1 января (для 31 декабря — 1,
/// для 1 января — до следующего года).
pub fn days_until_new_year(dt: &LocalDateTime) -> u32 {
    days_in_year(dt.year)
        .saturating_sub(day_of_year(dt))
        .saturating_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: u16, month: u16, day: u16) -> LocalDateTime {
        LocalDateTime {
            year,
            month,
            day,
            hour: 12,
            minute: 0,
            second: 0,
        }
    }

    #[test]
    fn phase_detects_holiday_eve_and_countdown() {
        assert_eq!(
            NewYearPhase::from_date(&date(2026, 1, 1)),
            NewYearPhase::Holiday
        );
        assert_eq!(
            NewYearPhase::from_date(&date(2026, 12, 31)),
            NewYearPhase::Eve
        );
        assert_eq!(
            NewYearPhase::from_date(&date(2026, 12, 23)),
            NewYearPhase::Countdown(9)
        );
        assert!(NewYearPhase::Holiday.is_holiday());
        assert!(NewYearPhase::Eve.is_holiday());
        assert!(!NewYearPhase::Countdown(5).is_holiday());
        assert_eq!(NewYearPhase::Holiday.days(), 0);
        assert_eq!(NewYearPhase::Eve.days(), 1);
        assert_eq!(NewYearPhase::Countdown(5).days(), 5);
    }

    #[test]
    fn countdown_handles_year_end_and_january_start() {
        assert_eq!(days_until_new_year(&date(2026, 12, 30)), 2);
        assert_eq!(days_until_new_year(&date(2026, 12, 31)), 1);
        assert_eq!(days_until_new_year(&date(2026, 1, 2)), 364);
        assert_eq!(days_until_new_year(&date(2026, 12, 23)), 9);
    }

    #[test]
    fn countdown_matches_day_of_year_formula() {
        for (month, day, expected) in [
            (1, 2, 364),
            (2, 1, 334),
            (3, 1, 306),
            (11, 1, 61),
            (12, 1, 31),
            (12, 23, 9),
            (12, 31, 1),
        ] {
            assert_eq!(
                days_until_new_year(&date(2026, month, day)),
                expected,
                "{day}.{month}.2026"
            );
        }
    }

    #[test]
    fn leap_year_is_counted_correctly() {
        assert!(is_leap_year(2028));
        assert!(!is_leap_year(2026));
        assert!(!is_leap_year(2100));
        assert!(is_leap_year(2000));
        assert_eq!(days_in_year(2028), 366);
        assert_eq!(days_in_year(2026), 365);
        assert_eq!(day_of_year(&date(2028, 3, 1)), 61);
        assert_eq!(day_of_year(&date(2026, 3, 1)), 60);
        assert_eq!(days_until_new_year(&date(2028, 1, 2)), 365);
        assert_eq!(
            NewYearPhase::from_date(&date(2028, 12, 30)),
            NewYearPhase::Countdown(2)
        );
    }
}
