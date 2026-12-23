//! Сезонный виджет: определяет пору года по локальным часам компьютера
//! и подбирает оформление строго по сезону — снегопад зимой, распускающиеся
//! листья и цветы весной, солнце летом и листопад осенью. Никаких сетевых
//! запросов и изменений в системе.

use crate::extras::LocalDateTime;

/// Метеорологическая пора года (по календарным месяцам).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Season {
    Neutral,
    Spring,
    Summer,
    Autumn,
}

impl Season {
    /// Пора года по номеру месяца (1–12): декабрь–февраль — пауза,
    /// март–май — весна, июнь–август — лето, сентябрь–ноябрь — осень.
    pub fn from_month(month: u16) -> Self {
        match month {
            3..=5 => Self::Spring,
            6..=8 => Self::Summer,
            9..=11 => Self::Autumn,
            _ => Self::Neutral,
        }
    }

    /// Пора года по локальной дате с системных часов.
    pub fn from_date(date: &LocalDateTime) -> Self {
        Self::from_month(date.month)
    }

    /// Русская подпись (ключ локализации).
    pub fn label(self) -> &'static str {
        match self {
            Self::Neutral => "Пауза",
            Self::Spring => "Весна",
            Self::Summer => "Лето",
            Self::Autumn => "Осень",
        }
    }

    /// Короткое описание сезонной сцены (ключ локализации).
    pub fn caption(self) -> &'static str {
        match self {
            Self::Neutral => "Сезонные эффекты отключены.",
            Self::Spring => "На ветвях распускаются молодые листья.",
            Self::Summer => "Солнце ласково согревает всё вокруг.",
            Self::Autumn => "Листья кружатся в золотом листопаде.",
        }
    }

    /// Эмодзи-символ поры года для заголовка виджета.
    pub fn emoji(self) -> &'static str {
        match self {
            Self::Neutral => "•",
            Self::Spring => "🌸",
            Self::Summer => "☀",
            Self::Autumn => "🍂",
        }
    }
}

/// Локальная дата `ДД.ММ.ГГГГ` для виджета (не зависит от языка интерфейса).
pub fn date_text(dt: &LocalDateTime) -> String {
    format!("{:02}.{:02}.{:04}", dt.day, dt.month, dt.year)
}

/// Локальное время `ЧЧ:ММ:СС` для виджета.
pub fn time_text(dt: &LocalDateTime) -> String {
    format!("{:02}:{:02}:{:02}", dt.hour, dt.minute, dt.second)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(month: u16, day: u16, hour: u16, minute: u16, second: u16) -> LocalDateTime {
        LocalDateTime {
            year: 2026,
            month,
            day,
            hour,
            minute,
            second,
        }
    }

    #[test]
    fn every_month_maps_to_expected_season() {
        for month in [12, 1, 2] {
            assert_eq!(Season::from_month(month), Season::Neutral, "month {month}");
        }
        for month in [3, 4, 5] {
            assert_eq!(Season::from_month(month), Season::Spring, "month {month}");
        }
        for month in [6, 7, 8] {
            assert_eq!(Season::from_month(month), Season::Summer, "month {month}");
        }
        for month in [9, 10, 11] {
            assert_eq!(Season::from_month(month), Season::Autumn, "month {month}");
        }
    }

    #[test]
    fn date_uses_local_month_and_year_boundaries() {
        assert_eq!(
            Season::from_date(&sample(12, 31, 23, 59, 59)),
            Season::Neutral
        );
        assert_eq!(Season::from_date(&sample(1, 1, 0, 0, 0)), Season::Neutral);
        assert_eq!(Season::from_date(&sample(3, 1, 0, 0, 0)), Season::Spring);
        assert_eq!(Season::from_date(&sample(6, 1, 12, 0, 0)), Season::Summer);
        assert_eq!(Season::from_date(&sample(9, 1, 12, 0, 0)), Season::Autumn);
        assert_eq!(
            Season::from_date(&sample(11, 30, 23, 59, 59)),
            Season::Autumn
        );
    }

    #[test]
    fn season_presentation_is_distinct() {
        let all = [
            Season::Neutral,
            Season::Spring,
            Season::Summer,
            Season::Autumn,
        ];
        for (i, a) in all.iter().enumerate() {
            assert!(!a.label().is_empty());
            assert!(!a.caption().is_empty());
            assert!(!a.emoji().is_empty());
            for b in &all[i + 1..] {
                assert_ne!(a.label(), b.label());
                assert_ne!(a.caption(), b.caption());
                assert_ne!(a.emoji(), b.emoji());
            }
        }
    }

    #[test]
    fn widget_date_and_time_are_zero_padded() {
        let dt = sample(3, 7, 9, 5, 4);
        assert_eq!(date_text(&dt), "07.03.2026");
        assert_eq!(time_text(&dt), "09:05:04");
    }
}
