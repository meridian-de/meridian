//! The theme of GTK 3 apps in the variant of the style in use, which GTK 3
//! does not follow itself: a theme with a dark variant under its own name,
//! "-dark" after it, is swapped for it in the dark style and back.

use std::{path::PathBuf, rc::Rc};

use gio::prelude::*;

use crate::motion;

pub struct GtkTheme {
    interface: gio::Settings,
}

impl GtkTheme {
    pub fn follow() -> Option<Rc<Self>> {
        let interface = motion::settings_if_installed("org.gnome.desktop.interface")?;
        let theme = Rc::new(Self { interface });
        for key in ["color-scheme", "gtk-theme"] {
            let weak = Rc::downgrade(&theme);
            theme.interface.connect_changed(Some(key), move |_, _| {
                if let Some(theme) = weak.upgrade() {
                    theme.show();
                }
            });
        }
        theme.show();
        Some(theme)
    }

    fn show(&self) {
        let dark = self.interface.string("color-scheme") == "prefer-dark";
        let theme = self.interface.string("gtk-theme");
        if let Some(variant) = variant(&theme, dark, installed) {
            let _ = self.interface.set_string("gtk-theme", &variant);
        }
    }
}

fn variant(theme: &str, dark: bool, installed: impl Fn(&str) -> bool) -> Option<String> {
    let light = theme
        .strip_suffix("-dark")
        .or_else(|| theme.strip_suffix("-Dark"));
    match (dark, light) {
        (true, None) => [format!("{theme}-dark"), format!("{theme}-Dark")]
            .into_iter()
            .find(|name| installed(name)),
        (false, Some(light)) => installed(light).then(|| light.to_owned()),
        _ => None,
    }
}

fn installed(name: &str) -> bool {
    matches!(name, "Adwaita" | "Adwaita-dark")
        || std::iter::once(glib::user_data_dir().join("themes"))
            .chain(std::iter::once(glib::home_dir().join(".themes")))
            .chain(
                glib::system_data_dirs()
                    .into_iter()
                    .map(|dir| dir.join("themes")),
            )
            .any(|base: PathBuf| base.join(name).join("gtk-3.0").is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_style_takes_its_own_variant_of_a_theme_that_has_both() {
        let installed = |name: &str| matches!(name, "paper" | "paper-dark" | "Ink" | "Ink-Dark");
        assert_eq!(
            variant("paper", true, installed).as_deref(),
            Some("paper-dark")
        );
        assert_eq!(
            variant("paper-dark", false, installed).as_deref(),
            Some("paper")
        );
        assert_eq!(variant("Ink", true, installed).as_deref(), Some("Ink-Dark"));
        assert_eq!(variant("paper-dark", true, installed), None, "already dark");
        assert_eq!(variant("paper", false, installed), None, "already light");
        assert_eq!(variant("plain", true, installed), None, "no dark variant");
        assert_eq!(
            variant("lone-dark", false, installed),
            None,
            "no light variant"
        );
    }
}
