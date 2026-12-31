//! What kind of computer this is, sent alongside usage so answers and
//! timings can be read against the hardware they came from.

use serde::{Deserialize, Serialize};
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};

/// Machine details. The field names are part of the evaluation envelope
/// (see `eval`), so they are not to be renamed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub os: String,
    pub os_version: String,
    /// The processor's brand name.
    pub cpu: String,
    /// Logical cores.
    pub cores: usize,
    pub memory_mb: u64,
    /// Graphics adapter names, joined with ", ". `None` when they cannot be
    /// read cheaply.
    pub gpu: Option<String>,
    /// Primary display size in physical pixels, `[0, 0]` until known.
    pub screen: [u32; 2],
    /// Overlay window size in physical pixels, `[0, 0]` until known.
    pub window: [u32; 2],
}

impl Machine {
    /// Reads what can be read without the window system. The display and
    /// window sizes are filled in later by the app, which is what knows them.
    pub fn detect() -> Self {
        let system = System::new_with_specifics(
            RefreshKind::nothing()
                .with_cpu(CpuRefreshKind::nothing())
                .with_memory(MemoryRefreshKind::nothing().with_ram()),
        );
        let cpu = system
            .cpus()
            .first()
            .map(|cpu| cpu.brand().trim().to_string())
            .unwrap_or_default();
        Self {
            os: System::name().unwrap_or_default(),
            os_version: System::os_version().unwrap_or_default(),
            cpu,
            cores: system.cpus().len(),
            memory_mb: system.total_memory() / (1024 * 1024),
            gpu: gpu_names(),
            screen: [0, 0],
            window: [0, 0],
        }
    }
}

/// The display adapters Windows lists in the registry, which costs a few
/// key reads where asking WMI would start a process.
#[cfg(windows)]
fn gpu_names() -> Option<String> {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;

    /// The device class every display adapter is filed under.
    const DISPLAY_ADAPTERS: &str =
        r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";

    let class = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(DISPLAY_ADAPTERS)
        .ok()?;
    let mut names: Vec<String> = Vec::new();
    for adapter in class.enum_keys().flatten() {
        // Adapters are the numbered subkeys; "Properties" and the like are not.
        if !adapter.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(name) = class
            .open_subkey(&adapter)
            .and_then(|key| key.get_value::<String, _>("DriverDesc"))
        else {
            continue;
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.is_empty() {
        return None;
    }
    Some(names.join(", "))
}

/// Not read on other systems: there is no equally cheap place to look.
#[cfg(not(windows))]
fn gpu_names() -> Option<String> {
    None
}
