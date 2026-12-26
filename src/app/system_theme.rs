// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Dark or light setting of a Linux desktop. The window library does not know
//! it, so it is read from the desktop's settings portal and followed.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const NAMESPACE: &str = "org.freedesktop.appearance";
const KEY: &str = "color-scheme";

#[zbus::proxy(
    interface = "org.freedesktop.portal.Settings",
    default_service = "org.freedesktop.portal.Desktop",
    default_path = "/org/freedesktop/portal/desktop",
    gen_async = false
)]
trait Settings {
    fn read_one(&self, namespace: &str, key: &str) -> zbus::Result<zbus::zvariant::OwnedValue>;

    #[zbus(signal)]
    fn setting_changed(
        &self,
        namespace: &str,
        key: &str,
        value: zbus::zvariant::Value<'_>,
    ) -> zbus::Result<()>;
}

/// 1 asks for dark and 2 for light. 0 is "no preference", which is the normal
/// light look on GNOME.
fn is_dark(scheme: u32) -> bool {
    scheme == 1
}

/// Follows the setting in the background; true is dark. Without a portal it
/// stays dark.
pub fn watch(changed: impl Fn() + Send + 'static) -> Arc<AtomicBool> {
    let dark = Arc::new(AtomicBool::new(true));
    let shared = dark.clone();
    std::thread::spawn(move || {
        let _ = follow(&shared, &changed);
    });
    dark
}

fn follow(dark: &AtomicBool, changed: &dyn Fn()) -> zbus::Result<()> {
    let set = |scheme: u32| {
        dark.store(is_dark(scheme), Ordering::Relaxed);
        changed();
    };
    let connection = zbus::blocking::Connection::session()?;
    let portal = SettingsProxy::new(&connection)?;
    // Listen first, so that no change is missed.
    let changes = portal.receive_setting_changed()?;
    if let Ok(scheme) = u32::try_from(portal.read_one(NAMESPACE, KEY)?) {
        set(scheme);
    }
    for change in changes {
        let args = change.args()?;
        if args.namespace == NAMESPACE
            && args.key == KEY
            && let Ok(scheme) = u32::try_from(&args.value)
        {
            set(scheme);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Needs a desktop: `JMC_DESKTOP=1 cargo test --lib desktop_theme -- --nocapture`
    #[test]
    fn desktop_theme() {
        if std::env::var_os("JMC_DESKTOP").is_none() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let dark = super::watch(move || {
            let _ = tx.send(());
        });
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("the desktop tells its setting");
        println!("dark: {}", dark.load(std::sync::atomic::Ordering::Relaxed));
    }
}
