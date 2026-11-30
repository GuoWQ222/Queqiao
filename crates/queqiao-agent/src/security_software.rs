//! Security software running on this PC, known by its processes' names: named to the viewer when this PC's sound
//! cannot be recorded, since such software lets only the programs it trusts record (Kaspersky Endpoint Security
//! refused Queqiao every recording on a laptop, loopback and microphone alike, while a widely known program recorded).

/// Security programs' process names (lower case) and the product each belongs to, in the order they are named.
#[cfg_attr(not(windows), allow(dead_code))]
const KNOWN: &[(&str, &str)] = &[
    ("avp.exe", "Kaspersky"),
    ("avpui.exe", "Kaspersky"),
    ("hipsdaemon.exe", "Huorong (火绒)"),
    ("hipstray.exe", "Huorong (火绒)"),
    ("usysdiag.exe", "Huorong (火绒)"),
    ("wsctrl.exe", "Lenovo PC Manager security (联想电脑管家)"),
    ("wsctrl11.exe", "Lenovo PC Manager security (联想电脑管家)"),
    ("360tray.exe", "360"),
    ("360sd.exe", "360"),
    ("zhudongfangyu.exe", "360"),
    ("qqpctray.exe", "Tencent PC Manager (腾讯电脑管家)"),
    ("qqpcrtp.exe", "Tencent PC Manager (腾讯电脑管家)"),
    ("kxetray.exe", "Kingsoft Antivirus (金山毒霸)"),
    ("kxescore.exe", "Kingsoft Antivirus (金山毒霸)"),
    ("ekrn.exe", "ESET"),
    ("avastsvc.exe", "Avast"),
    ("avgsvc.exe", "AVG"),
    ("bdagent.exe", "Bitdefender"),
    ("vsserv.exe", "Bitdefender"),
    ("nortonsecurity.exe", "Norton"),
    ("mcshield.exe", "McAfee"),
    ("mfemms.exe", "McAfee"),
];

/// The products among these process names, each once, in [`KNOWN`]'s order.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn products(names: impl IntoIterator<Item = String>) -> Vec<&'static str> {
    let names: Vec<String> = names
        .into_iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    let mut found: Vec<&'static str> = Vec::new();
    for (process, product) in KNOWN {
        if names.iter().any(|name| name == process) && !found.contains(product) {
            found.push(product);
        }
    }
    found
}

/// The known security products running on this PC now (none on other systems).
pub(crate) fn running() -> Vec<&'static str> {
    #[cfg(windows)]
    {
        products(process_names())
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Every running process's program name ("avp.exe").
#[cfg(windows)]
fn process_names() -> Vec<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok();
    while more {
        let length = entry
            .szExeFile
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(entry.szExeFile.len());
        names.push(String::from_utf16_lossy(&entry.szExeFile[..length]));
        more = unsafe { Process32NextW(snapshot, &mut entry) }.is_ok();
    }
    let _ = unsafe { CloseHandle(snapshot) };
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Named by their processes whatever the case, each product once, unknown programs left out.
    #[test]
    fn security_products_are_named_by_their_processes() {
        let names = [
            "svchost.exe",
            "AVP.exe",
            "avpui.exe",
            "360Tray.exe",
            "queqiao-agent.exe",
        ];
        assert_eq!(
            products(names.iter().map(|name| name.to_string())),
            ["Kaspersky", "360"]
        );
        assert!(products(["explorer.exe".to_string()]).is_empty());
    }
}
