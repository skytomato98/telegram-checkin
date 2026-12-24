//! Linux uses an actual Oxigram UI snapshot. No monitor wake-up, foreground
//! stealing, window arrangement or Windows power request is involved.
pub struct PowerRequestGuard;
impl PowerRequestGuard {
    pub fn for_capture() -> Result<Self, String> {
        Ok(Self)
    }
    pub fn for_automation() -> Result<Self, String> {
        Ok(Self)
    }
}
pub fn restore_window_state() {}
