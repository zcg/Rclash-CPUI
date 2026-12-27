#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NavPage {
    Home,
    Proxies,
    Profiles,
    Tailscale,
    Connections,
    Rules,
    Logs,
    Settings,
}

impl NavPage {
    pub const ALL: [NavPage; 8] = [
        NavPage::Home,
        NavPage::Proxies,
        NavPage::Profiles,
        NavPage::Tailscale,
        NavPage::Connections,
        NavPage::Rules,
        NavPage::Logs,
        NavPage::Settings,
    ];
}

impl NavPage {
    pub const PRIMARY: [Self; 4] = [Self::Home, Self::Proxies, Self::Profiles, Self::Settings];

    pub fn primary(self) -> Self {
        match self {
            Self::Connections => Self::Home,
            Self::Rules => Self::Profiles,
            Self::Logs => Self::Settings,
            Self::Tailscale => Self::Home,
            page => page,
        }
    }

    pub fn title(self, strings: &crate::i18n::I18nStrings) -> &'static str {
        match self {
            Self::Home => strings.nav_home,
            Self::Proxies => strings.nav_proxies,
            Self::Tailscale => "Tailscale",
            Self::Profiles => strings.nav_profiles,
            Self::Connections => strings.nav_connections,
            Self::Rules => strings.nav_rules,
            Self::Logs => strings.nav_logs,
            Self::Settings => strings.nav_settings,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_route_has_a_primary_destination() {
        for page in NavPage::ALL {
            assert!(NavPage::PRIMARY.contains(&page.primary()));
            assert_eq!(page.primary().primary(), page.primary());
        }
    }
}
