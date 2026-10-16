//! XSETTINGS: what X11 toolkits read for their look, the scale they draw at
//! among it, from a window owning `_XSETTINGS_S0`.

use std::collections::BTreeMap;

use x11rb::{
    connection::Connection as _,
    protocol::xproto::{ConnectionExt as _, CreateWindowAux, PropMode, Screen, WindowClass},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

use super::{Handled, atoms::Atoms};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting {
    Integer(i32),
}

impl From<i32> for Setting {
    fn from(value: i32) -> Self {
        Self::Integer(value)
    }
}

pub struct XSettings {
    window: u32,
    values: BTreeMap<String, (Setting, u32)>,
    serial: u32,
}

impl XSettings {
    pub fn new(
        conn: &RustConnection,
        screen: &Screen,
        atoms: &Atoms,
    ) -> Result<Self, x11rb::errors::ReplyOrIdError> {
        let window = conn.generate_id()?;
        conn.create_window(
            screen.root_depth,
            window,
            screen.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new(),
        )?;
        conn.set_selection_owner(window, atoms._XSETTINGS_S0, x11rb::CURRENT_TIME)?;
        Ok(Self {
            window,
            values: BTreeMap::new(),
            serial: 0,
        })
    }

    pub fn window(&self) -> u32 {
        self.window
    }

    /// Takes `settings` over those set before; toolkits hear of them only
    /// when a value differs.
    pub fn set(
        &mut self,
        conn: &RustConnection,
        atoms: &Atoms,
        settings: Vec<(String, Setting)>,
    ) -> Handled {
        let mut changed = false;
        for (name, value) in settings {
            debug_assert!(valid_name(&name), "{name} is no XSETTINGS name");
            if self.values.get(&name).is_some_and(|(had, _)| *had == value) {
                continue;
            }
            self.values.insert(name, (value, self.serial));
            changed = true;
        }
        if !changed {
            return Ok(());
        }
        conn.change_property8(
            PropMode::REPLACE,
            self.window,
            atoms._XSETTINGS_SETTINGS,
            atoms._XSETTINGS_SETTINGS,
            &self.serialized(),
        )?;
        self.serial = self.serial.wrapping_add(1);
        Ok(())
    }

    fn serialized(&self) -> Vec<u8> {
        let mut data = vec![u8::from(cfg!(target_endian = "big")), 0, 0, 0];
        data.extend(self.serial.to_ne_bytes());
        data.extend(
            u32::try_from(self.values.len())
                .unwrap_or(u32::MAX)
                .to_ne_bytes(),
        );
        for (name, (value, changed)) in &self.values {
            const INTEGER: u8 = 0;
            data.extend([INTEGER, 0]);
            data.extend(u16::try_from(name.len()).unwrap_or(u16::MAX).to_ne_bytes());
            padded(&mut data, name.as_bytes());
            data.extend(changed.to_ne_bytes());
            let Setting::Integer(value) = value;
            data.extend(value.to_ne_bytes());
        }
        data
    }
}

fn padded(data: &mut Vec<u8>, bytes: &[u8]) {
    data.extend(bytes);
    data.extend(std::iter::repeat_n(0, (4 - bytes.len() % 4) % 4));
}

fn valid_name(name: &str) -> bool {
    name.split('/').all(|word| {
        word.chars()
            .next()
            .is_some_and(|first| !first.is_ascii_digit())
            && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

#[cfg(test)]
mod tests {
    use super::{Setting, XSettings, valid_name};

    #[test]
    fn settings_are_laid_out_as_the_spec_has_them() {
        let mut settings = XSettings {
            window: 0,
            values: std::collections::BTreeMap::new(),
            serial: 3,
        };
        settings
            .values
            .insert("Xft/DPI".to_owned(), (Setting::Integer(98_304), 2));
        let data = settings.serialized();
        let mut expected = vec![u8::from(cfg!(target_endian = "big")), 0, 0, 0];
        expected.extend(3_u32.to_ne_bytes());
        expected.extend(1_u32.to_ne_bytes());
        expected.extend([0, 0]);
        expected.extend(7_u16.to_ne_bytes());
        expected.extend(b"Xft/DPI\0");
        expected.extend(2_u32.to_ne_bytes());
        expected.extend(98_304_i32.to_ne_bytes());
        assert_eq!(data, expected);
    }

    #[test]
    fn names_are_checked() {
        assert!(valid_name("Gdk/WindowScalingFactor"));
        assert!(!valid_name("Gdk//Scale"));
        assert!(!valid_name("/Gdk"));
        assert!(!valid_name("Net/3D"));
    }
}
