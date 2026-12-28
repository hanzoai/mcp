//! Linux. Everything goes through `hanzo-computer` (AT-SPI, XTEST, EWMH,
//! GetImage). Its contract has no operation for holding a single key, dragging
//! with the right or middle button, or minimizing, maximizing, resizing, moving
//! and closing a window, so those are refused.

use std::collections::HashMap;

use super::native::{Control, Extra};
use super::PlatformInfo;

#[derive(Default)]
pub struct Linux;

pub type LinuxControl = Control<Linux>;

impl Extra for Linux {
    fn platform_info(&self) -> PlatformInfo {
        let display = std::env::var_os("DISPLAY").is_some();
        let mut backends = HashMap::new();
        backends.insert("quartz".to_string(), false);
        backends.insert("x11".to_string(), display);
        backends.insert("xdotool".to_string(), false);
        backends.insert("scrot".to_string(), false);
        backends.insert("win32".to_string(), false);

        PlatformInfo {
            platform: "linux".to_string(),
            native_available: display,
            backends,
        }
    }
}
