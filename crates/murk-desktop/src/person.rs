//! Whether somebody sits at the computer.

use std::time::Duration;

/// Without a key or the mouse for this long, nobody is taken to be reading. A message
/// that comes in then stays unread on the other devices.
pub const AWAY: Duration = Duration::from_secs(120);

/// How long nobody has touched the keyboard or the mouse, in any program. None where
/// the system is not asked, which is everywhere but on Windows.
pub fn idle() -> Option<Duration> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::GetTickCount;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        let mut last = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: the structure is ours and names its own size.
        if unsafe { GetLastInputInfo(&mut last) } == 0 {
            return None;
        }
        // SAFETY: takes nothing and cannot fail.
        let now = unsafe { GetTickCount() };
        // Both start again at zero after 49 days.
        Some(Duration::from_millis(now.wrapping_sub(last.dwTime).into()))
    }
    #[cfg(not(windows))]
    None
}

/// Whether nobody has been at the computer for a while, as far as can be told.
pub fn away() -> bool {
    idle().is_some_and(|t| t > AWAY)
}
