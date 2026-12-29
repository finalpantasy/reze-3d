//! Opening the graphics driver. The Vulkan loader starts every driver on the PC, also that of the small
//! graphics unit inside the processor, which is never drawn on here and was seen to take 13 to 38 s
//! on a busy PC where the card's own takes 0.6 s. So the card's driver is asked alone first.

/// Selecting a CPU Vulkan device must be explicit. A partial device name
/// (even "soft") never enables it on an ordinary interactive workstation.
pub fn software(prefer: Option<&str>) -> bool {
    prefer.is_some_and(|name| name.eq_ignore_ascii_case("software"))
}

#[test]
fn software_vulkan_requires_the_whole_option() {
    assert!(software(Some("software")));
    assert!(software(Some("Software")));
    for p in [None, Some(""), Some("soft"), Some("NVIDIA"), Some("llvmpipe")] {
        assert!(!software(p));
    }
}

/// Runs `look` with only NVIDIA's driver to be found and, when `good` says that is not enough, again with all.
#[cfg(windows)]
pub fn opened<T>(mut look: impl FnMut() -> T, good: impl Fn(&T) -> bool) -> T {
    use std::sync::Mutex;
    const ONLY: &str = "VK_LOADER_DRIVERS_SELECT";
    // the loader reads it while it opens, so one at a time
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let chosen = [ONLY, "VK_LOADER_DRIVERS_DISABLE", "VK_DRIVER_FILES", "VK_ICD_FILENAMES", "VK_ADD_DRIVER_FILES"];
    if chosen.iter().all(|n| std::env::var_os(n).is_none()) {
        // SAFETY: always sound on Windows, as the function's own page says.
        unsafe { std::env::set_var(ONLY, "nv-vk*") };
        let got = look();
        // SAFETY: as above. Programs started from here choose for themselves.
        unsafe { std::env::remove_var(ONLY) };
        if good(&got) {
            return got;
        }
    }
    look()
}

#[cfg(not(windows))]
pub fn opened<T>(mut look: impl FnMut() -> T, _good: impl Fn(&T) -> bool) -> T {
    look()
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn asks_the_card_alone_first_and_then_all() {
        let now = || std::env::var("VK_LOADER_DRIVERS_SELECT").ok();
        if now().is_some() {
            return;
        }
        let mut asked = Vec::new();
        assert_eq!(super::opened(|| { asked.push(now()); 7 }, |_| true), 7);
        assert_eq!(asked, [Some("nv-vk*".to_string())]);
        asked.clear();
        super::opened(|| asked.push(now()), |_| false);
        assert_eq!(asked, [Some("nv-vk*".to_string()), None]);
        assert_eq!(now(), None, "nothing stays behind");
    }
}
