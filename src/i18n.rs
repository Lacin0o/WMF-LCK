// WMF Control (Windows Mac Fan Control) - MIT License
//! Minimal translation support (English / Slovak).
//!
//! Every user-visible string is written as `tr("English", "Slovensky")` right where it
//! is used, so both texts stay next to each other in the code. The language is a
//! process-wide setting; "automatic" follows the Windows display language
//! (Slovak or Czech -> Slovak, anything else -> English).

use crate::config::{Lang, PredictiveMode, Profile};
use std::sync::atomic::{AtomicU8, Ordering};

static LANG: AtomicU8 = AtomicU8::new(0);

pub fn set(l: Lang) {
    LANG.store(
        match l {
            Lang::En => 0,
            Lang::Sk => 1,
        },
        Ordering::Relaxed,
    );
}

/// Apply the saved preference (`None` = follow Windows).
pub fn init(pref: Option<Lang>) {
    set(pref.unwrap_or_else(system_default));
}

pub fn current() -> Lang {
    if LANG.load(Ordering::Relaxed) == 1 { Lang::Sk } else { Lang::En }
}

pub fn is_sk() -> bool {
    current() == Lang::Sk
}

/// Pick the text for the current language.
pub fn tr(en: &'static str, sk: &'static str) -> &'static str {
    if is_sk() { sk } else { en }
}

/// Language of the Windows user interface.
pub fn system_default() -> Lang {
    #[cfg(windows)]
    {
        let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
        // primary language id: 0x1B Slovak, 0x05 Czech
        match id & 0x3FF {
            0x1B | 0x05 => Lang::Sk,
            _ => Lang::En,
        }
    }
    #[cfg(not(windows))]
    Lang::En
}

pub fn profile_name(p: Profile) -> &'static str {
    match p {
        Profile::Auto => tr("Auto", "Auto"),
        Profile::Custom => tr("Predictive", "Prediktívny"),
        Profile::Silent => tr("Silent", "Tichý"),
        Profile::FullBlast => tr("Full Blast", "Naplno"),
    }
}

pub fn prediction_name(m: PredictiveMode) -> &'static str {
    match m {
        PredictiveMode::Off => tr("Off", "Vypnutá"),
        PredictiveMode::Silent => tr("Gentle", "Jemná"),
        PredictiveMode::Balanced => tr("Balanced", "Vyvážená"),
        PredictiveMode::Aggressive => tr("Aggressive", "Agresívna"),
    }
}
