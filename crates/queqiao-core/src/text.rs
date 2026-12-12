//! The words people see, in their language: the one chosen in Settings (Display language), else the system's:
//! Simplified Chinese when Windows' display language is Chinese (Linux: LANG; macOS: the preferred languages), English
//! otherwise.
//! `QUEQIAO_LANG=en` or `zh` supplies a default before a person saves a choice (tests). Reports and logs stay English
//! (tests read them).
//!
//! A text is looked up by its English wording, so code reads as English; one without a translation shows in
//! English. `{name}` marks a value filled in by [`trf`].

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    English,
    Chinese,
}

/// What Settings' "Display language" holds: the system's language, or one of Queqiao's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LanguageChoice {
    #[default]
    System,
    Chinese,
    English,
}

impl LanguageChoice {
    pub const ALL: [LanguageChoice; 3] = [
        LanguageChoice::System,
        LanguageChoice::Chinese,
        LanguageChoice::English,
    ];

    /// As Settings lists it: each language in its own words, so anyone can find theirs.
    pub fn label(self) -> &'static str {
        match self {
            LanguageChoice::System => tr("Same as the system"),
            LanguageChoice::Chinese => "简体中文",
            LanguageChoice::English => "English",
        }
    }

    fn word(self) -> &'static str {
        match self {
            LanguageChoice::System => "system",
            LanguageChoice::Chinese => "zh",
            LanguageChoice::English => "en",
        }
    }

    /// As the file keeps it (an unknown value is not a saved choice).
    fn from_word(word: &str) -> Option<LanguageChoice> {
        LanguageChoice::ALL
            .into_iter()
            .find(|choice| choice.word() == word.trim())
    }
}

/// The language in use (0: not decided yet, then 1 English, 2 Chinese): decided on first use, changed by
/// [`choose_language`] while the program runs (what is drawn after that is in the new language).
static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn language() -> Language {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Language::English,
        2 => Language::Chinese,
        _ => {
            let decided = decide();
            CURRENT.store(code(decided), Ordering::Relaxed);
            decided
        }
    }
}

fn code(language: Language) -> u8 {
    match language {
        Language::English => 1,
        Language::Chinese => 2,
    }
}

fn decide() -> Language {
    resolve_language(
        read_choice(),
        std::env::var("QUEQIAO_LANG").ok().as_deref(),
        system_language(),
    )
}

/// A saved Settings choice belongs to the person and wins over a launch-time language override. The override supplies
/// a language only before a person has chosen one, which keeps test launches predictable without undoing their choice.
fn resolve_language(
    choice: Option<LanguageChoice>,
    override_language: Option<&str>,
    system: Language,
) -> Language {
    match choice {
        Some(LanguageChoice::English) => Language::English,
        Some(LanguageChoice::Chinese) => Language::Chinese,
        Some(LanguageChoice::System) => system,
        None => match override_language {
            Some("en") => Language::English,
            Some("zh") => Language::Chinese,
            _ => system,
        },
    }
}

fn language_for_choice(choice: LanguageChoice) -> Language {
    match choice {
        LanguageChoice::English => Language::English,
        LanguageChoice::Chinese => Language::Chinese,
        LanguageChoice::System => system_language(),
    }
}

/// The file that keeps the choice: one word (system, zh or en) in this person's Queqiao folder.
fn choice_file() -> Option<std::path::PathBuf> {
    crate::config_folder()
        .ok()
        .map(|folder| folder.join("language.txt"))
}

/// The display language chosen in Settings (the system's when none was).
pub fn saved_choice() -> LanguageChoice {
    read_choice().unwrap_or_default()
}

fn read_choice() -> Option<LanguageChoice> {
    let word = std::fs::read_to_string(choice_file()?).ok()?;
    LanguageChoice::from_word(&word)
}

/// Keeps `choice` for every Queqiao program of this person, and uses it in this one from now on.
pub fn choose_language(choice: LanguageChoice) -> std::io::Result<()> {
    let path = choice_file().ok_or_else(|| std::io::Error::other("no settings folder"))?;
    std::fs::write(path, choice.word())?;
    CURRENT.store(code(language_for_choice(choice)), Ordering::Relaxed);
    Ok(())
}

#[cfg(windows)]
fn system_language() -> Language {
    // The primary language of the display language (LANGID & 0x3FF); 0x04 is Chinese.
    let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    if id & 0x3FF == 0x04 {
        Language::Chinese
    } else {
        Language::English
    }
}

/// macOS: the first of the person's preferred languages in System Settings ("zh-Hans-CN" is Chinese); the locale's
/// variables only where that list cannot be read (programs launchd starts get no LANG).
#[cfg(target_os = "macos")]
fn system_language() -> Language {
    match crate::platform::preferred_language() {
        Some(tag) if tag.starts_with("zh") => Language::Chinese,
        Some(_) => Language::English,
        None => locale_language(),
    }
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn system_language() -> Language {
    locale_language()
}

/// The locale's language, as programs read it: LC_ALL, else LC_MESSAGES, else LANG ("zh_CN.UTF-8" is Chinese).
#[cfg(not(windows))]
fn locale_language() -> Language {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
        .unwrap_or_default();
    if locale.starts_with("zh") {
        Language::Chinese
    } else {
        Language::English
    }
}

/// `english` in the user's language.
/// `english` and its translations (to read text written in any language Queqiao speaks).
pub fn in_all_languages(english: &'static str) -> Vec<&'static str> {
    let mut all = vec![english];
    all.extend(
        CHINESE
            .iter()
            .filter(|(source, _)| *source == english)
            .map(|(_, chinese)| *chinese),
    );
    all
}

pub fn tr(english: &'static str) -> &'static str {
    translate(english, language())
}

/// `text` in the person's language when it is one of the table's sentences (one made elsewhere, as a note from the
/// Queqiao service), else as it is.
pub fn tr_known(text: &str) -> String {
    match language() {
        Language::English => text.to_string(),
        Language::Chinese => CHINESE
            .iter()
            .find(|(source, _)| *source == text)
            .map_or_else(|| text.to_string(), |(_, chinese)| (*chinese).to_string()),
    }
}

/// Whether `text` (one the other side sent) is one of the texts translated here.
pub fn is_known(text: &str) -> bool {
    CHINESE.iter().any(|(source, _)| *source == text)
}

/// [`tr`] with each `{name}` replaced by its value.
pub fn trf(english: &'static str, values: &[(&str, &str)]) -> String {
    fill(tr(english), values)
}

fn translate(english: &'static str, language: Language) -> &'static str {
    match language {
        Language::English => english,
        Language::Chinese => CHINESE
            .iter()
            .find(|(source, _)| *source == english)
            .map_or(english, |(_, chinese)| chinese),
    }
}

/// A relay's place as people read it (the user, 2026-11-26: "add the relay's name"): its name from the account server
/// ("shanghai", "hong-kong") in words ("Shanghai", "Hong Kong"), in the person's language when the table has the
/// place (上海). Empty for an empty name.
pub fn relay_place(name: &str) -> String {
    relay_place_in(name, language())
}

/// [`relay_place`] in English or in Chinese, for the phone apps (they pick by the phone's language).
pub fn relay_place_for(name: &str, chinese: bool) -> String {
    relay_place_in(
        name,
        if chinese {
            Language::Chinese
        } else {
            Language::English
        },
    )
}

fn relay_place_in(name: &str, language: Language) -> String {
    let words = crate::account::relay_public_name(name)
        .split(['-', '_', ' '])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    // The server also advertises compact names, such as "北京4" and "shanghai2".
    let city = words.trim_end_matches(|c: char| c.is_ascii_digit());
    if city.is_empty() {
        return words;
    }
    let number = &words[city.len()..];
    let place = city.trim_end();
    let place = if place.eq_ignore_ascii_case("hongkong") {
        "Hong Kong"
    } else {
        place
    };
    let shown = match language {
        Language::English => place,
        Language::Chinese => CHINESE
            .iter()
            .find(|(source, _)| source.eq_ignore_ascii_case(place))
            .map_or(place, |(_, chinese)| *chinese),
    };
    if number.is_empty() {
        shown.to_owned()
    } else {
        format!("{shown} {number}")
    }
}

fn fill(text: &str, values: &[(&str, &str)]) -> String {
    let mut out = text.to_string();
    for (name, value) in values {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}

/// English -> Simplified Chinese.
const CHINESE: &[(&str, &str)] = &[
    ("Account  {name}", "账号  {name}"),
    ("A device of your account", "本账号的设备"),
    ("Queqiao  ·  Remote help", "鹊桥  ·  远程帮助"),
    ("Queqiao  ·  Remote control", "鹊桥  ·  远程控制"),
    ("Allow control of this computer?", "允许对方控制这台电脑？"),
    (
        "They can see your screen and use your keyboard and mouse.",
        "允许后，对方可以查看屏幕并操作键盘和鼠标。",
    ),
    (
        "Declining automatically in {seconds} s",
        "{seconds} 秒后自动拒绝",
    ),
    ("Queqiao", "鹊桥"),
    (
        "OpenJoystickDriver could not deliver gamepad input. Open it on the Mac, check virtual gamepad output and reconnect.",
        "OpenJoystickDriver 无法转发手柄输入。请在 Mac 上打开它，检查虚拟手柄输出，然后重新连接。",
    ),
    // Notifications: their headings and buttons.
    ("New device on your account", "账号有新设备登录"),
    ("A device's key changed", "设备密钥已更换"),
    ("This PC was used remotely", "这台电脑曾被远程使用"),
    ("Change password", "修改密码"),
    ("It was me", "是我本人"),
    ("Logged out", "已退出登录"),
    // Logging in and the device list.
    ("Queqiao - log in", "鹊桥 - 登录"),
    ("Server (host:port)", "服务器（主机:端口）"),
    (
        "Server certificate fingerprint (SHA-256)",
        "服务器证书指纹（SHA-256）",
    ),
    ("User name", "用户名"),
    ("Password", "密码"),
    ("Log in", "登录"),
    ("Please fill in all four fields.", "请填写全部四项。"),
    (
        "Signed in as {user}. Your devices:",
        "已登录：{user}。你的设备：",
    ),
    (
        "Double-click a device to connect to it.",
        "双击设备即可连接。",
    ),
    ("Log out", "退出登录"),
    ("Connect", "连接"),
    ("Online", "在线"),
    ("Offline", "离线"),
    ("this PC", "本机"),
    ("Connected to {name}.", "已连接到 {name}。"),
    (
        "The session with {name} has ended.",
        "与 {name} 的会话已结束。",
    ),
    (
        "Could not connect to {name}: {error}",
        "无法连接到 {name}：{error}",
    ),
    (
        "no connection was made within 30 seconds",
        "30 秒内未能建立连接",
    ),
    (
        "{name} is offline: Queqiao is not running there.",
        "{name} 不在线：那台电脑上没有运行鹊桥。",
    ),
    (
        "Lost the connection to the server ({reason}). Trying again...",
        "与服务器的连接已断开（{reason}）。正在重试……",
    ),
    ("Connected to the server again.", "已重新连接到服务器。"),
    (
        "The server cannot be reached ({error}). Trying again...",
        "无法连接到服务器（{error}）。正在重试……",
    ),
    // The controlled PC's sound refused by its security software (told to the viewer).
    (
        "Security software on that PC does not let Queqiao record its sound (Windows refused it). Add Queqiao (queqiao-agent.exe) to its trusted applications there, and the sound comes by itself.",
        "那台电脑上的安全软件不让鹊桥录制它的声音（Windows 拒绝了录音）。在那个软件里把鹊桥（queqiao-agent.exe）设为信任的程序，声音就会自动传过来。",
    ),
    (
        "That PC's security software ({products}) does not let Queqiao record its sound. Add Queqiao (queqiao-agent.exe) to its trusted applications there, and the sound comes by itself.",
        "那台电脑上的安全软件（{products}）不让鹊桥录制它的声音。在那个软件里把鹊桥（queqiao-agent.exe）设为信任的程序，声音就会自动传过来。",
    ),
    (
        "That PC's sound comes through now.",
        "现在能听到那台电脑的声音了。",
    ),
    // The controlled PC: tray, banner, consent, privacy screen.
    (
        "{viewer} is controlling this PC",
        "{viewer} 正在控制这台电脑",
    ),
    ("End", "结束"),
    ("Hide", "隐藏"),
    ("Queqiao - allow remote control?", "鹊桥 - 允许远程控制？"),
    (
        "{viewer}, a device of your account, wants to control this PC.",
        "你账号下的设备 {viewer} 想要控制这台电脑。",
    ),
    ("Deny", "拒绝"),
    ("Allow", "允许"),
    (
        "Denied automatically in {seconds} s unless you allow it.",
        "{seconds} 秒后自动拒绝，除非你允许。",
    ),
    (
        "Queqiao: {viewer} is controlling this PC",
        "鹊桥：{viewer} 正在控制这台电脑",
    ),
    (
        "Queqiao: ready for your devices",
        "鹊桥：已就绪，等待你的设备连接",
    ),
    ("Queqiao: ready", "鹊桥：已就绪"),
    (
        "Queqiao: cannot reach the server, trying again",
        "鹊桥：连不上服务器，正在重试",
    ),
    ("Queqiao: not logged in", "鹊桥：未登录"),
    ("Log in...", "登录……"),
    ("Check for updates...", "检查更新……"),
    ("Wake-on-LAN check...", "检查网络唤醒……"),
    (
        "Wake-on-LAN on this PC (another device of your account wakes it through a PC on the same network):",
        "这台电脑的网络唤醒（你账号的其他设备通过同一网络里的电脑来唤醒它）：",
    ),
    ("yes", "是"),
    ("no", "否"),
    ("unknown", "未知"),
    (
        "- {connection} ({device}): may wake the PC: {armed}; on a magic packet: {magic}",
        "- {connection}（{device}）：允许唤醒电脑：{armed}；响应魔术包：{magic}",
    ),
    (
        "  A Wi-Fi card can seldom wake a PC that is off: use a network cable for it.",
        "  无线网卡很少能唤醒已关机的电脑：请改用网线。",
    ),
    ("- No network card found.", "- 没有找到网卡。"),
    (
        "- Fast Startup is on: many network cards do not wake a PC shut down with it. Turn it off in Control Panel > Power Options > Choose what the power buttons do.",
        "- 已开启快速启动：用它关机后，很多网卡无法唤醒电脑。请在“控制面板 > 电源选项 > 选择电源按钮的功能”中关闭。",
    ),
    (
        "Windows is ready. If the PC still does not wake, turn on Wake on LAN (or Power On by PCI-E) in its BIOS/UEFI.",
        "Windows 这边已就绪。如果电脑仍无法唤醒，请在 BIOS/UEFI 中开启 Wake on LAN（或 Power On by PCI-E）。",
    ),
    (
        "To set: Device Manager > Network adapters > the wired card > Power Management: Allow this device to wake the computer, and Only allow a magic packet; Advanced: Wake on Magic Packet: Enabled (this needs an administrator). Then Wake on LAN in the BIOS/UEFI.",
        "设置方法：设备管理器 > 网络适配器 > 有线网卡 > 电源管理：勾选“允许此设备唤醒计算机”和“只允许幻数据包唤醒计算机”；高级：Wake on Magic Packet 设为“启用”（需要管理员）。然后在 BIOS/UEFI 中开启 Wake on LAN。",
    ),
    (
        "Queqiao is up to date (version {version}).",
        "鹊桥已是最新版本（{version}）。",
    ),
    (
        "Installing Queqiao {version}. Queqiao closes for a moment and starts again.\n\n{notes}",
        "正在安装鹊桥 {version}。鹊桥会关闭片刻，然后重新启动。\n\n{notes}",
    ),
    ("The update check failed: {error}", "检查更新失败：{error}"),
    // The update window (update_art.rs).
    ("Queqiao update", "鹊桥更新"),
    ("Try again", "重试"),
    ("Checking for updates", "正在检查更新"),
    ("Downloading the update", "正在下载更新"),
    ("Checking the update", "正在校验更新"),
    ("Installing the update", "正在安装更新"),
    ("Queqiao is up to date", "鹊桥已是最新版本"),
    ("This version is held back", "此版本暂不安装"),
    ("Altair", "牛郎星"),
    ("Vega", "织女星"),
    ("Download in background", "后台下载"),
    ("Continue in background", "后台继续"),
    ("The update did not come through", "更新未能完成"),
    (
        "Version {version} on this PC; asking where updates are published.",
        "本机版本 {version}，正在向更新发布处查询。",
    ),
    ("{done} of {total}", "{done} / {total}"),
    (
        "Its signature and checksum are checked before it is installed.",
        "安装前会核对它的签名和校验值。",
    ),
    (
        "Queqiao closes for a moment and starts again by itself.",
        "鹊桥会关闭片刻，然后自动重新启动。",
    ),
    (
        "Version {version} is the latest.",
        "版本 {version} 已是最新。",
    ),
    (
        "It did not start on this PC and was put back.",
        "它在本机未能正常启动，已退回原版本。",
    ),
    ("{seconds} s left", "剩余 {seconds} 秒"),
    ("{minutes} min left", "剩余 {minutes} 分钟"),
    ("What's new", "更新内容"),
    ("About updates", "关于更新"),
    ("What you can do", "可以这样做"),
    (
        "Every update is signed by Queqiao and checked before it is installed.",
        "每个更新都有鹊桥的签名，安装前会先核对。",
    ),
    (
        "Queqiao looks for a newer version once a day by itself.",
        "鹊桥每天会自动检查一次新版本。",
    ),
    (
        "Check this PC's connection to the internet, then try again.",
        "检查本机的网络连接，然后重试。",
    ),
    (
        "Or leave it: Queqiao tries again by itself tomorrow.",
        "也可以稍后再说：鹊桥明天会自动再试。",
    ),
    // A later version offered (the update window asks first: the user, 2026-12-05; the words as Android's).
    ("A new version is ready", "有新版本"),
    ("Download and install", "下载并安装"),
    ("Not now", "以后再说"),
    (
        "The download is {size}. It is checked before it is installed.",
        "需要下载 {size}，安装前会先校验。",
    ),
    ("Nothing is installed without your OK", "未经你同意不会安装"),
    ("Installed only if you agree", "仅在你同意后安装"),
    ("Installs as soon as it is checked", "校验通过后立即安装"),
    (
        "Your settings and devices stay as they are",
        "设置和设备列表保持不变",
    ),
    ("Checked just now", "刚刚检查过"),
    (
        "This PC stays on version {version}",
        "本机继续使用版本 {version}",
    ),
    ("Nothing was changed on this PC", "本机未做任何更改"),
    (
        "Queqiao {version} did not start on this PC and was put back. Queqiao waits for a later version.",
        "鹊桥 {version} 在这台电脑上没能启动，已恢复为原来的版本。鹊桥会等待更新的版本。",
    ),
    (
        "Updates come with an installed Queqiao (installed with queqiao-setup).",
        "只有用 queqiao-setup 安装的鹊桥才会更新。",
    ),
    ("Queqiao - log in this PC", "鹊桥 - 登录这台电脑"),
    ("Logging in...", "正在登录……"),
    ("Wrong user name or password.", "用户名或密码错误。"),
    (
        "Too many failed logins: try again in {minutes} minutes.",
        "登录失败次数过多：请 {minutes} 分钟后再试。",
    ),
    (
        "Too many new accounts from this network: try again in {minutes} minutes.",
        "这个网络新建的账号过多：请 {minutes} 分钟后再试。",
    ),
    ("That user name is taken.", "这个用户名已被占用。"),
    (
        "This account has as many devices as it may have: remove one of them first.",
        "这个账号的设备数量已达上限：请先移除其中一台。",
    ),
    (
        "This PC is not logged in, so nobody can be let in to help. Log in first: Log in at the bottom left of this window.",
        "这台电脑还没有登录，暂时无法让别人来协助。请先登录：点击本窗口左下角的“登录”。",
    ),
    (
        "This PC cannot reach the server now, so nobody can be let in to help. Check the network: it keeps trying.",
        "这台电脑暂时连不上服务器，无法让别人来协助。请检查网络：它会一直重试。",
    ),
    ("End the session", "结束会话"),
    (
        "Let my account's devices control this PC",
        "允许我账号下的设备控制这台电脑",
    ),
    ("Ask me before each session", "每次会话前询问我"),
    ("Share the clipboard", "共享剪贴板"),
    ("Receive files", "接收文件"),
    (
        "Allow remote command lines and port mapping",
        "允许远程命令行和端口映射",
    ),
    (
        "Could not save the startup setting: {error}",
        "无法保存自启动设置：{error}",
    ),
    ("Start with Windows", "开机自动启动"),
    ("Start when I sign in", "登录时自动启动"),
    ("Yes", "是"),
    ("No", "否"),
    (
        "Files to send (paths, separated by ;):",
        "要发送的文件（路径，用 ; 分隔）：",
    ),
    ("Lock this PC when a session ends", "会话结束时锁定这台电脑"),
    (
        "Lock these settings with a password...",
        "用密码锁定这些设置……",
    ),
    ("Remove the settings password...", "移除设置密码……"),
    ("The settings password:", "设置密码："),
    ("A password for these settings:", "为这些设置设一个密码："),
    ("The same password again:", "再输入一次同样的密码："),
    ("Quit Queqiao on this PC", "退出这台电脑上的鹊桥"),
    (
        "This PC is being used remotely with Queqiao. Its screen stays dark and its keyboard and mouse stay off until the session ends. Ctrl+Alt+Del gives them back.",
        "这台电脑正在通过鹊桥被远程使用。会话结束前屏幕保持黑屏，键盘和鼠标暂时不可用。按 Ctrl+Alt+Del 可恢复。",
    ),
    // The session window.
    ("Send Ctrl+Alt+Del", "发送 Ctrl+Alt+Del"),
    ("Lock that PC", "锁定那台电脑"),
    ("Restart Queqiao on that PC", "重启那台电脑上的鹊桥"),
    ("Restart that PC...", "重启那台电脑……"),
    ("Play that PC's sound", "播放那台电脑的声音"),
    ("Mute that PC's speakers", "被控端静音"),
    ("Darken that PC's screen", "隐私屏"),
    ("Open a command line on that PC", "在那台电脑上打开命令行"),
    ("Full screen ({key})", "全屏（{key}）"),
    ("Game mouse ({key})", "游戏鼠标（{key}）"),
    ("Hotkeys...", "快捷键……"),
    (
        "Full screen key (for example Ctrl+Alt+F):",
        "全屏快捷键（例如 Ctrl+Alt+F）：",
    ),
    (
        "Game mouse key (for example Ctrl+Alt+M):",
        "游戏鼠标快捷键（例如 Ctrl+Alt+M）：",
    ),
    (
        "Previous screen key (for example Ctrl+Alt+Left):",
        "上一个屏幕快捷键（例如 Ctrl+Alt+Left）：",
    ),
    (
        "Next screen key (for example Ctrl+Alt+Right):",
        "下一个屏幕快捷键（例如 Ctrl+Alt+Right）：",
    ),
    (
        "Boss key, hides this window at once (for example Ctrl+Alt+H; empty: none):",
        "老板键，立即隐藏此窗口（例如 Ctrl+Alt+H；留空：不用）：",
    ),
    (
        "Not a key Queqiao can use: {key}. A key is Ctrl and/or Alt (Shift may be added) with one letter, digit, F1 to F12 or Enter, Space, Home and the like.",
        "鹊桥无法使用这个快捷键：{key}。快捷键需包含 Ctrl 和/或 Alt（可加 Shift），再加一个字母、数字、F1 到 F12，或 Enter、Space、Home 等。",
    ),
    ("Always on top", "窗口置顶"),
    ("Transfers...", "传输列表……"),
    ("Queqiao - transfers", "鹊桥 - 传输列表"),
    (
        "Files on their way (sent and received):",
        "正在传输的文件（发送与接收）：",
    ),
    ("Pause / resume", "暂停 / 继续"),
    ("Cancel", "取消"),
    ("Install Queqiao", "安装鹊桥"),
    ("Install", "安装"),
    (
        "Queqiao will be installed on this PC: its programs in {folder}, and the Queqiao service, which starts Queqiao with Windows and lets a session show the sign-in, lock and UAC screens. Windows will ask once for an administrator to allow the service.",
        "鹊桥将安装在这台电脑上：程序位于 {folder}，并安装鹊桥服务。鹊桥服务会随 Windows 启动鹊桥，并让远程会话能看到登录、锁屏和 UAC 界面。Windows 会请求一次管理员权限以允许安装该服务。",
    ),
    // The installer's wizard (2026-11-27).
    ("< Back", "< 上一步"),
    ("Next >", "下一步 >"),
    ("Browse...", "浏览……"),
    ("Finish", "完成"),
    ("Welcome", "欢迎"),
    ("Location", "安装位置"),
    ("Setup", "安装程序"),
    ("Queqiao Setup", "鹊桥 安装"),
    ("Welcome to Queqiao", "欢迎使用 鹊桥"),
    (
        "This wizard installs Queqiao on this PC.",
        "本向导将在这台电脑上安装鹊桥。",
    ),
    (
        "Queqiao lets you use your own computers from anywhere, and lets someone you trust help you.",
        "鹊桥让你随时随地使用自己的电脑，也能让你信任的人远程帮助你。",
    ),
    (
        "It installs the Queqiao service too, so that the sign-in, lock and UAC screens can be shown in a session. Windows will ask once for an administrator's permission.",
        "同时会安装鹊桥服务，使远程会话能显示登录、锁屏和 UAC 界面。Windows 会请求一次管理员权限。",
    ),
    (
        "Where this PC has no virtual audio cable, VB-CABLE by VB-Audio is installed too, so that a microphone sent in a session is heard here. The origin of VB-CABLE: www.vb-cable.com. VB-CABLE is a donationware, all participations are welcome.",
        "如果这台电脑还没有虚拟音频线，还会一并安装 VB-Audio 的 VB-CABLE，使会话中传来的麦克风声音能在这里被听到。VB-CABLE 的来源：www.vb-cable.com。VB-CABLE 是捐赠软件，欢迎任何形式的支持。",
    ),
    ("Click Next to continue.", "点击“下一步”继续。"),
    ("Choose where to install", "选择安装位置"),
    (
        "Queqiao's programs go into this folder.",
        "鹊桥的程序将安装到这个文件夹。",
    ),
    ("Install to", "安装到"),
    (
        "Queqiao is installed here already: an update keeps its folder.",
        "鹊桥已安装在这里：更新时保持原安装目录。",
    ),
    (
        "Space needed: {needed}  ·  available: {free}",
        "所需空间：{needed}  ·  可用空间：{free}",
    ),
    (
        "Queqiao was quit in this session. It starts again the next time you sign in.",
        "鹊桥已在这个会话中退出，下次登录时会重新启动。",
    ),
    (
        "Queqiao runs for the person at this PC's screen, not in Remote Desktop sessions.",
        "鹊桥只为这台电脑屏幕前的人运行，不在远程桌面会话中运行。",
    ),
    (
        "Queqiao did not start in this session. Try again in a moment; if it still does not start, restart this PC.",
        "鹊桥没有在这个会话中启动。请稍后再试；如果仍然无法启动，请重启这台电脑。",
    ),
    (
        "Queqiao runs as a service on this PC, and it could not be started in this session: {error}",
        "鹊桥在这台电脑上以服务方式运行，但无法在这个会话中启动：{error}",
    ),
    ("Create a desktop shortcut", "创建桌面快捷方式"),
    (
        "The Queqiao service is installed too (sign-in, lock and UAC screens in a session). Windows asks once for an administrator's permission.",
        "同时安装鹊桥服务，让会话中能看到登录、锁屏和 UAC 界面；Windows 会请求一次管理员权限。",
    ),
    ("Choose a folder for Queqiao", "为鹊桥选择文件夹"),
    ("Installing", "正在安装"),
    (
        "Please wait while Queqiao is installed.",
        "正在安装鹊桥，请稍候。",
    ),
    ("Preparing...", "正在准备……"),
    ("Closing Queqiao...", "正在关闭鹊桥……"),
    ("Copying {file}...", "正在复制 {file}……"),
    ("Installing the Queqiao service...", "正在安装鹊桥服务……"),
    ("Installing the display driver...", "正在安装显示驱动……"),
    (
        "Installing the game controller driver...",
        "正在安装游戏手柄驱动……",
    ),
    (
        "Installing the virtual audio cable...",
        "正在安装虚拟音频线……",
    ),
    ("Starting Queqiao...", "正在启动鹊桥……"),
    ("Adding Queqiao to Windows...", "正在将鹊桥添加到 Windows……"),
    ("Making shortcuts...", "正在创建快捷方式……"),
    ("Done.", "完成。"),
    ("Queqiao is installed", "鹊桥已安装"),
    (
        "Find it in the Start menu or on the desktop.",
        "可在开始菜单或桌面上找到它。",
    ),
    (
        "Queqiao and its service are running, and start with Windows.",
        "鹊桥及其服务已在运行，并会随 Windows 启动。",
    ),
    ("Open Queqiao now", "立即打开鹊桥"),
    ("Queqiao was not installed", "鹊桥未能安装"),
    (
        "Nothing of it was left half done.",
        "没有留下安装了一半的文件。",
    ),
    ("Choose a folder for Queqiao.", "请为鹊桥选择一个文件夹。"),
    (
        "Choose a folder on a drive of this PC, such as C:\\Queqiao.",
        "请选择这台电脑磁盘上的文件夹，例如 C:\\Queqiao。",
    ),
    (
        "Choose a folder, not a whole drive.",
        "请选择一个文件夹，而不是整个磁盘。",
    ),
    (
        "That is not a folder name Windows can use.",
        "Windows 不能使用这个文件夹名称。",
    ),
    (
        "Queqiao must go on a fixed drive of this PC, not a network or removable one.",
        "鹊桥必须安装在这台电脑的本地磁盘上，不能是网络或移动磁盘。",
    ),
    (
        "Queqiao is installed in {folder}. To install it elsewhere, uninstall it first.",
        "鹊桥已安装在 {folder}。如需安装到别处，请先卸载。",
    ),
    (
        "A file has that name. Choose a folder.",
        "这里有一个同名文件，请选择一个文件夹。",
    ),
    (
        "This folder holds other files. Choose an empty folder or a new one.",
        "这个文件夹中有其他文件。请选择一个空文件夹或新文件夹。",
    ),
    (
        "You cannot write to this folder without an administrator. Choose a folder of your own, such as the one suggested.",
        "没有管理员权限无法写入这个文件夹。请选择你自己的文件夹，例如建议的位置。",
    ),
    (
        "There is not enough room on {drive}: {needed} needed, {free} free.",
        "{drive} 空间不足：需要 {needed}，可用 {free}。",
    ),
    (
        "Windows did not allow the Queqiao service (the administrator's permission was not given), so nothing was installed. Run the installer again and choose Yes when Windows asks.",
        "Windows 没有允许安装鹊桥服务（未获得管理员权限），因此没有安装任何内容。请重新运行安装程序，并在 Windows 询问时选择“是”。",
    ),
    ("Details: {error}", "详细信息：{error}"),
    (
        "This folder belongs to another user of this PC. Choose a folder of your own, such as the one suggested.",
        "这个文件夹属于这台电脑的其他用户。请选择你自己的文件夹，例如建议的位置。",
    ),
    ("Queqiao release key", "鹊桥发布密钥"),
    (
        "The release key is in {file}, sealed with your passphrase. Its public half is in {file}.pub.\n\nKeep the key file and the passphrase safe, best on a USB stick away from this PC: with both, anyone can publish updates to every Queqiao, and neither can be recovered.",
        "发布密钥已保存在 {file}，并用你的口令加密。它的公钥在 {file}.pub。\n\n请妥善保管密钥文件和口令，最好放在远离这台电脑的 U 盘里：同时拿到两者的人就能向所有鹊桥发布更新，而且两者都无法找回。",
    ),
    (
        "The passphrase of the release key {file}:",
        "发布密钥 {file} 的口令：",
    ),
    (
        "Choose a passphrase for the new release key (at least 12 characters). Anyone who has the key file and this passphrase can publish updates to every Queqiao. It cannot be recovered: keep it safe.",
        "为新的发布密钥设置口令（至少 12 个字符）。同时拥有密钥文件和这个口令的人就能向所有鹊桥发布更新。口令无法找回，请妥善保管。",
    ),
    (
        "The passphrase needs at least 12 characters.",
        "口令至少需要 12 个字符。",
    ),
    ("Type the passphrase again.", "请再输入一次口令。"),
    (
        "The two passphrases differ: no release key was made.",
        "两次输入的口令不一致：没有生成发布密钥。",
    ),
    ("Installing...", "正在安装……"),
    (
        "Queqiao is installed. Find it in the Start menu.",
        "鹊桥已安装，可在开始菜单中找到。",
    ),
    ("Remove Queqiao from this PC?", "要从这台电脑上卸载鹊桥吗？"),
    (
        "Queqiao has been removed from this PC.",
        "鹊桥已从这台电脑上卸载。",
    ),
    ("sending", "发送"),
    ("receiving", "接收"),
    ("paused", "已暂停"),
    ("Custom bitrate...", "自定义码率……"),
    (
        "Highest bitrate in Mbit/s (0: as the quality setting says):",
        "最高码率（Mbit/s，0 表示按画质设置）：",
    ),
    (
        "Send Windows shortcuts to that PC (Win, Alt+Tab)",
        "把 Windows 快捷键发给那台电脑（Win、Alt+Tab）",
    ),
    ("Frame rate", "帧率"),
    ("Picture quality", "画质"),
    ("Resolution", "分辨率"),
    ("That PC's resolution", "那台电脑的分辨率"),
    ("Not offered by that PC's Queqiao", "那台电脑的鹊桥不支持"),
    ("Cannot be changed", "无法更改"),
    ("Its own", "原始分辨率"),
    ("Other resolutions", "其他分辨率"),
    ("Other scaling rates", "其他缩放比例"),
    (
        "Drawing was turned on again too soon: try again in a moment.",
        "标注开启得太频繁：请稍后再试。",
    ),
    (
        "{device} reaches {target} from this PC through port mapping.",
        "{device} 正通过端口映射从这台电脑访问 {target}。",
    ),
    ("Fit this window", "适应本窗口"),
    (
        "The size of that PC's screen nearest to this window's, for a sharp picture.",
        "把那台电脑的屏幕设为最接近本窗口的大小，画面更清晰。",
    ),
    ("Picture size", "画面大小"),
    ("Super Screen", "超级屏幕"),
    ("Off: that PC's own screens", "关闭：使用那台电脑自己的屏幕"),
    ("Super Screen scale", "超级屏幕缩放"),
    (
        "Text and icons on that PC as large in this window as this PC's own.",
        "让那台电脑上的文字和图标在本窗口中与本机的一样大。",
    ),
    (
        "A virtual screen on that PC at this size: its programs draw at full sharpness; its own screens go dark meanwhile.",
        "在那台电脑上建立这个大小的虚拟屏幕，程序按此分辨率绘制，画面更清晰；期间它自己的屏幕会熄灭。",
    ),
    ("Not changed", "未更改"),
    ("Account", "账号"),
    ("Change the password", "修改密码"),
    ("The account's current password:", "账号的当前密码："),
    (
        "New password (8 to 128 characters):",
        "新密码（8 到 128 个字符）：",
    ),
    ("The new password again:", "再输入一次新密码："),
    (
        "The two new passwords are not the same.",
        "两次输入的新密码不一致。",
    ),
    (
        "The new password is the same as the current one.",
        "新密码与当前密码相同。",
    ),
    ("Rename this PC", "重命名这台电脑"),
    (
        "A name for this PC (empty: its own):",
        "这台电脑的名称（留空：使用它自己的名称）：",
    ),
    (
        "A new name for {name} (empty: its own):",
        "{name} 的新名称（留空：使用它自己的名称）：",
    ),
    (
        "Log in to change the account's password.",
        "登录后可修改账号密码。",
    ),
    (
        "The password of {user}. Changing it logs out your other devices at once: log in on them with the new one.",
        "账号 {user} 的密码。修改后你的其他设备会立即退出登录，需用新密码重新登录。",
    ),
    ("Change password...", "修改密码……"),
    ("This PC's name", "这台电脑的名称"),
    (
        "As your devices show it, once this PC is online.",
        "这台电脑上线后，这里会显示你的设备看到的名称。",
    ),
    (
        "Your devices show this PC as {name}.",
        "你的设备将这台电脑显示为 {name}。",
    ),
    (
        "The account's password was changed. Your other devices were logged out: log in on them with the new password.",
        "账号密码已修改。你的其他设备已退出登录，请在这些设备上用新密码登录。",
    ),
    (
        "The account's password was changed on another device, so this PC was logged out. Log in again with the new password.",
        "账号密码已在另一台设备上修改，这台电脑已退出登录。请用新密码重新登录。",
    ),
    (
        "The password was not changed: {error}",
        "密码未修改：{error}",
    ),
    // The account server's reasons for refusing a password change (read with tr_known; one with a number in
    // password_problem).
    ("the current password is wrong", "当前密码不正确"),
    (
        "a password has 8 to 128 characters and is not the user name",
        "密码为 8 到 128 个字符，且不能与用户名相同",
    ),
    (
        "the server did not answer the password check",
        "服务器没有回应密码检查",
    ),
    (
        "the server did not answer the password change",
        "服务器没有回应密码修改",
    ),
    (
        "too many wrong passwords: try again in {minutes} minutes",
        "密码错误次数过多：请在 {minutes} 分钟后再试",
    ),
    ("Log in first.", "请先登录。"),
    ("The name was not changed: {error}", "名称未修改：{error}"),
    (
        "{device} is not online: its session was not ended.",
        "{device} 不在线，未能断开它的远程控制。",
    ),
    (
        "the account server cannot rename devices yet",
        "账号服务器还不支持重命名设备",
    ),
    ("Keep working with the lid closed", "合上盖子后继续工作"),
    (
        "While this laptop is on its power adapter, closing the lid does not put it to sleep, so your devices can still reach and control it. The Queqiao service sets Windows' lid action, and sets it back when this is turned off.",
        "这台笔记本电脑接通电源时，合上盖子不会让它睡眠，你的设备仍能连接并控制它。鹊桥服务会设置 Windows 的合盖操作，关闭此项时恢复原来的设置。",
    ),
    (
        crate::protocol::SUPER_ENCODER_FAILED,
        "被控端未能启动视频编码器。",
    ),
    (
        crate::protocol::SUPER_CAPTURE_FAILED,
        "被控端未能采集新屏幕的画面。",
    ),
    (
        crate::protocol::SUPER_RESTORE_FAILED,
        "被控端未能恢复普通屏幕，请重新连接。",
    ),
    ("Super Screen switch failed", "超级屏幕切换失败"),
    (
        "The ordinary screen is back. You can continue controlling it.",
        "已返回普通屏幕，可以继续控制。",
    ),
    (
        "The ordinary screen has not appeared yet. Try reconnecting.",
        "暂未收到普通屏幕画面，可以尝试重新连接。",
    ),
    ("Got it", "知道了"),
    (
        crate::protocol::NO_SCREEN_STAND_IN,
        "那台电脑没有亮着的屏幕（笔记本电脑合上了盖子，或没有接显示器）：本次会话期间鹊桥用一个虚拟屏幕代替。",
    ),
    (
        crate::protocol::SUPER_DRIVER_MISSING,
        "超级屏幕需要鹊桥的显示驱动，但那台电脑上没有：请在那台电脑上重新安装鹊桥，并安装鹊桥服务（Windows 会请求管理员同意）。",
    ),
    (
        crate::protocol::SUPER_DRIVER_NOT_STARTED,
        "鹊桥的显示驱动未能在那台电脑上启动：请重启那台电脑后再试；如果仍然不行，请在那台电脑上重新安装鹊桥。",
    ),
    (
        crate::protocol::SUPER_DRIVER_RESTART,
        "鹊桥的显示驱动已在那台电脑上重新安装：请重启那台电脑一次后再试。",
    ),
    (
        "Super Screen is not available on X11: a virtual screen there needs the X server's dummy driver or a kernel module.",
        "X11 下没有超级屏幕：在那里建立虚拟屏幕需要 X 服务器的 dummy 驱动或内核模块。",
    ),
    (
        "Super Screen on Linux works with GNOME on Wayland for now, not on this desktop.",
        "Linux 上的超级屏幕目前只支持 Wayland 下的 GNOME，不支持这个桌面。",
    ),
    (
        "GNOME's own remote desktop is not available on that PC, so Super Screen is not either: {why}",
        "那台电脑上没有 GNOME 自己的远程桌面，因此也无法使用超级屏幕：{why}",
    ),
    (
        "Super Screen goes up to {max} x {max}.",
        "超级屏幕最大为 {max} x {max}。",
    ),
    (
        "GNOME did not make the virtual screen: {why}",
        "GNOME 未能建立虚拟屏幕：{why}",
    ),
    (
        "This Mac cannot make a virtual screen, so Super Screen is not available: {why}",
        "这台 Mac 无法建立虚拟屏幕，因此无法使用超级屏幕：{why}",
    ),
    (
        "macOS did not make the virtual screen: {why}",
        "macOS 未能建立虚拟屏幕：{why}",
    ),
    ("Keep this Mac awake", "让这台 Mac 保持唤醒"),
    (
        "So your devices can reach it while nobody uses it. The Queqiao service sets the Mac's own sleep setting.",
        "无人使用时，你的设备仍可连接它。由 Queqiao 服务设置 Mac 自身的睡眠选项。",
    ),
    (
        "Never (the Mac's own sleep settings)",
        "从不（按 Mac 自身的睡眠设置）",
    ),
    ("Always", "始终"),
    ("On the power adapter", "仅在接通电源时"),
    ("Screens", "屏幕"),
    ("Screen {n}", "屏幕 {n}"),
    ("Virtual screen {n}", "虚拟屏幕 {n}"),
    ("Add a virtual screen", "添加虚拟屏幕"),
    (
        "A screen beside that PC's own, as large as the one this window is on; it goes when the session ends.",
        "在那台电脑自己的屏幕旁边添加一块屏幕，大小与本窗口所在的屏幕相同；会话结束时移除。",
    ),
    ("Remove this virtual screen", "移除这块虚拟屏幕"),
    ("This screen", "这块屏幕"),
    ("Back into the session window", "放回会话窗口"),
    ("This screen's resolution", "这块屏幕的分辨率"),
    (
        "Screens can be shown in windows of their own from a Windows PC only for now.",
        "目前只有 Windows 电脑的屏幕可以在单独的窗口中显示。",
    ),
    (
        "No more screens can be shown in windows of their own.",
        "无法在单独的窗口中显示更多屏幕。",
    ),
    (
        "Super Screen is on: turn it off to show a screen in a window of its own.",
        "超级屏幕已开启：关闭后才能在单独的窗口中显示屏幕。",
    ),
    ("That screen is not there any more.", "那块屏幕已不存在。"),
    (
        "Super Screen came on: the screens are back in the session window.",
        "超级屏幕已开启：各屏幕已回到会话窗口。",
    ),
    (
        "That screen's window went back into the session window.",
        "那块屏幕的窗口已回到会话窗口。",
    ),
    (
        "Someone helping from another account cannot add screens to this PC.",
        "从其他账号协助的人不能给这台电脑添加屏幕。",
    ),
    (
        "Super Screen is on: turn it off to add a screen beside this PC's own.",
        "超级屏幕已开启：关闭后才能在这台电脑自己的屏幕旁边添加屏幕。",
    ),
    (
        "At most three virtual screens can be added beside this PC's own.",
        "最多只能在这台电脑自己的屏幕旁边添加三块虚拟屏幕。",
    ),
    (
        "Screens can be added beside a PC's own on Windows only for now.",
        "目前只有 Windows 电脑可以添加屏幕。",
    ),
    (
        "Screen {n} was not added in this session: it stays.",
        "屏幕 {n} 不是本次会话添加的：保留不动。",
    ),
    ("As that screen", "与那台电脑的屏幕一致"),
    ("30 frames per second", "每秒 30 帧"),
    ("60 frames per second", "每秒 60 帧"),
    ("90 frames per second", "每秒 90 帧"),
    ("120 frames per second", "每秒 120 帧"),
    ("144 frames per second", "每秒 144 帧"),
    ("165 frames per second", "每秒 165 帧"),
    ("240 frames per second", "每秒 240 帧"),
    ("The most both screens show", "两台电脑屏幕都支持的最高帧率"),
    (
        "Smooth (fewer bits, slow networks)",
        "流畅（码率低，适合慢速网络）",
    ),
    ("Balanced", "均衡"),
    (
        "Sharp (twice the bits, for text)",
        "清晰（码率加倍，适合文字）",
    ),
    (
        "Restart {agent}? Programs there may ask to save their work; unsaved work can be lost.",
        "要重启 {agent} 吗？那里的程序可能会要求保存工作，未保存的内容可能会丢失。",
    ),
    ("direct", "直连"),
    ("relayed", "中转"),
    // Helping someone of another account.
    ("Let someone help me...", "让别人帮助我……"),
    ("Queqiao - let someone help you", "鹊桥 - 让别人帮助你"),
    (
        "After code verification, select Allow even for your own account.",
        "验证后须点“允许”，同账号也一样。",
    ),
    (
        "Anyone with the help ID and code can connect without further approval.",
        "对方只需帮助 ID 和验证码即可连接，本机不会再弹窗确认。",
    ),
    (
        "Ask before each session is on. You must also approve the connection.",
        "已开启“每次会话前询问”，验证通过后仍需你在本机点击“允许”。",
    ),
    (
        "No code is needed. You must allow each request on this PC.",
        "对方可只填写帮助 ID，无需验证码。每次连接都需你在本机点击“允许”。",
    ),
    ("Help ID:", "帮助 ID："),
    ("Code:", "验证码："),
    ("New code", "换一个验证码"),
    ("Close", "关闭"),
    ("Help someone...", "帮助别人……"),
    (
        "Please help me with Queqiao. Paste this message into either field under Help someone or open the link below.",
        "请用鹊桥远程帮助我。复制整条消息，粘贴到“帮助别人”的任一输入框，或打开下方链接。",
    ),
    ("Create invitation", "生成临时邀请"),
    ("Copy invitation", "复制邀请"),
    ("Invitation copied", "邀请已复制"),
    (
        "Paste it in a chat with someone you trust.",
        "请粘贴到聊天窗口，发给你信任的人。",
    ),
    ("Create an account", "注册账号"),
    (
        "The two passwords are not the same.",
        "两次输入的密码不一致。",
    ),
    ("Creating the account...", "正在注册……"),
    ("Command lines...", "命令行……"),
    ("Opacity", "透明度"),
    ("That PC's pointer shape", "使用对方电脑的指针形状"),
    ("Game mouse speed", "游戏鼠标速度"),
    ("Picture codec", "画面编码"),
    ("Send my microphone", "发送我的麦克风"),
    ("Automatic", "自动"),
    ("AV1 (both PCs need it)", "AV1（两台电脑都需支持）"),
    ("H.265 (both PCs need it)", "H.265（两台电脑都需支持）"),
    ("4:4:4 colour (H.265)", "4:4:4 色彩（H.265）"),
    ("HDR streaming", "HDR 串流"),
    ("Compatible full screen (SDR)", "兼容全屏（SDR）"),
    ("Use desktop composition if the picture breaks up in full screen.", "全屏花屏时，使用 Windows 桌面合成显示画面。"),
    ("Uses HEVC Main 10 when both displays have HDR enabled.", "两端当前屏幕均开启 HDR 时，使用 H.265 10 位串流。"),
    ("HDR streaming · HDR active", "HDR 串流 · 正在显示 HDR"),
    ("HDR streaming · receiving SDR", "HDR 串流 · 当前画面为 SDR"),
    ("HDR streaming · viewing display in SDR", "HDR 串流 · 本地屏幕为 SDR"),
    ("HDR streaming · decoder or output unavailable", "HDR 串流 · 本地解码或输出不支持"),
    ("10-bit colour (H.265)", "10 位色彩（H.265）"),
    ("Slow (x0.5)", "慢（×0.5）"),
    ("Normal", "正常"),
    ("Fast (x2)", "快（×2）"),
    ("Opaque", "不透明"),
    ("Actual size (1:1)", "原始大小（1:1）"),
    ("Fit the window", "适应窗口"),
    (
        "{name}: detach (it keeps running)",
        "{name}：分离（继续运行）",
    ),
    ("{name}: show", "{name}：显示"),
    ("{name}: rename...", "{name}：重命名……"),
    ("{name}: end", "{name}：结束"),
    ("No command lines are open.", "没有打开的命令行。"),
    ("A name for this command line:", "这个命令行的名称："),
    (
        "Detached: the command line keeps running on that PC (Command lines... in the session menu shows it again).",
        "已分离：命令行仍在那台电脑上运行（会话菜单中的“命令行……”可再次显示）。",
    ),
    (
        "Copied: send it to the person who helps you.",
        "已复制，请发给帮助你的人。",
    ),
    (
        "Filled in from the clipboard: check it and press Connect.",
        "已从剪贴板填入，请核对后点“连接”。",
    ),
    (
        "Filled in from the invitation link: check it and press Connect.",
        "已从邀请链接填入，请核对后点“连接”。",
    ),
    ("Wake up", "唤醒"),
    ("More...", "更多……"),
    ("Rename...", "重命名……"),
    ("Favourite", "收藏"),
    ("Remove from the account...", "从账号中移除……"),
    (
        "A name of your own for {name}:",
        "为 {name} 起一个你自己的名字：",
    ),
    (
        "Remove {name} from the account? Its saved login ends; it needs the password again to come back.",
        "要把 {name} 从账号中移除吗？它保存的登录将失效，需要再次输入密码才能回来。",
    ),
    ("OK", "确定"),
    ("Select a device first.", "请先选择一台设备。"),
    ("Queqiao - help someone", "鹊桥 - 帮助别人"),
    (
        "Ask the person you help for the help ID and code that Queqiao shows them (tray menu: Let someone help me...).",
        "请向你要帮助的人索取鹊桥显示的帮助 ID 和验证码（托盘菜单：让别人帮助我……）。",
    ),
    ("Help ID", "帮助 ID"),
    ("wrong help ID or code", "帮助 ID 或验证码错误"),
    ("the person at that PC declined", "对方已拒绝远程帮助请求"),
    ("no answer to the help request", "远程帮助请求超时，请稍后重试"),
    (
        "that PC is answering another request: try again in a minute",
        "对方正在处理其他请求，请稍后重试",
    ),
    (
        "too many requests: please wait a moment, then ask again",
        "请求过于频繁，请稍后重试",
    ),
    (
        "Too many attempts. Try again in {minutes} minutes.",
        "尝试次数过多，请在 {minutes} 分钟后重试",
    ),
    ("Code", "验证码"),
    (
        "Code (leave empty to ask the person to allow it)",
        "验证码（留空则请对方确认）",
    ),
    (
        "{viewer} (account {user}) asks to help you on this PC. Allow it?",
        "{viewer}（账号 {user}）请求帮助你操作这台电脑。允许吗？",
    ),
    (
        "{viewer} (account {user}) wants to control this PC to help you.",
        "{viewer}（账号 {user}）想要控制这台电脑来帮助你。",
    ),
    (
        "{viewer} (account {user}) is helping on this PC",
        "{viewer}（账号 {user}）正在这台电脑上帮助你",
    ),
    // Command line windows.
    ("The session has ended.", "会话已结束。"),
    (
        "The command line ended (exit code {code}).",
        "命令行已结束（退出码 {code}）。",
    ),
    (
        "This window closes in 10 seconds.",
        "此窗口将在 10 秒后关闭。",
    ),
    (
        "Queqiao: the connection to the session ended.",
        "鹊桥：与会话的连接已断开。",
    ),
    ("Queqiao: the viewer is not there.", "鹊桥：找不到控制端。"),
    // The main window.
    ("Devices", "设备"),
    ("Help", "远程帮助"),
    ("Transfers", "传输"),
    ("Settings", "设置"),
    (
        "Devices logged in to your account can control each other.",
        "登录同一账号的设备之间可以互相控制。",
    ),
    (
        "Files sent and received in sessions.",
        "会话中发送和接收的文件。",
    ),
    (
        "What may happen on this PC, and how Queqiao runs.",
        "这台电脑上允许做什么，以及鹊桥如何运行。",
    ),
    ("Log in to see your devices.", "登录后即可看到你的设备。"),
    ("Stop", "停止"),
    (
        "Nothing yet: files sent in a session (drag them onto its window) and files received appear here.",
        "还没有记录：会话中发送的文件（拖到会话窗口上）和接收的文件会显示在这里。",
    ),
    ("Open received files", "打开接收的文件"),
    ("Clear the list", "清空列表"),
    (
        "This account's devices may control this PC",
        "本账号的设备可以控制这台电脑",
    ),
    ("Ask before each session", "每次会话前询问"),
    (
        "Allow command lines and port mapping",
        "允许命令行和端口映射",
    ),
    ("Lock this PC after a session", "会话结束后锁定这台电脑"),
    ("Check for updates", "检查更新"),
    ("Lock settings with a password...", "用密码锁定设置……"),
    ("Remove the settings password", "移除设置密码"),
    (
        "Type the help ID and the code you were given.",
        "请输入对方给你的帮助 ID 和验证码。",
    ),
    (
        "No devices yet: log in to this account on another PC, and it appears here.",
        "还没有其他设备：在另一台电脑上登录这个账号，它就会出现在这里。",
    ),
    ("Cannot reach the server", "无法连接服务器"),
    ("Not logged in", "未登录"),
    ("Let someone help this PC", "让别人帮助这台电脑"),
    (
        "Copy the invitation and send it to someone you trust. The code changes after use. Select Stop to close the invitation.",
        "生成邀请后，复制并发给你信任的人。验证码使用后会自动更换，点击“停止”可立即关闭邀请。",
    ),
    ("Help someone", "帮助别人"),
    (
        "Paste their invitation into either field. Check the ID and code, then select Connect.",
        "把对方发来的邀请粘贴到任一栏，核对帮助 ID 和验证码后点击“连接”。",
    ),
    ("This PC", "这台电脑"),
    ("Version {version}", "版本 {version}"),
    ("Remove from this account...", "从本账号中移除……"),
    (
        "Take {name} out of your account? It can no longer control your devices or be controlled until it logs in again.",
        "要把 {name} 从你的账号中移除吗？在它重新登录之前，它既不能控制你的设备，也不能被控制。",
    ),
    (
        "Log this PC out of your account? Your devices can no longer control it until it logs in again.",
        "要让这台电脑退出你的账号吗？在它重新登录之前，你的设备无法控制它。",
    ),
    ("Open Queqiao", "打开鹊桥"),
    (
        "from {peer} · {size} · {when}",
        "来自 {peer} · {size} · {when}",
    ),
    (
        "to {peer} · {size} · {when}",
        "发往 {peer} · {size} · {when}",
    ),
    (
        "The Queqiao viewer is not installed for you on this PC.",
        "这台电脑上没有为你安装鹊桥查看器。",
    ),
    ("Remote help", "远程帮助"),
    (
        "Someone of another account starts helping with:",
        "其他账号的人开始帮助时需要：",
    ),
    ("The code, then I allow it", "验证码，再由我允许"),
    ("The code alone", "只需验证码"),
    ("No code: I allow each request", "无需验证码，由我逐次允许"),
    ("Allow files while someone helps", "被帮助时允许传输文件"),
    (
        "The person at that PC answers this screen (sign-in, UAC or Ctrl+Alt+Del) themselves: someone helping cannot operate it.",
        "这个界面（登录、UAC 或 Ctrl+Alt+Del）由那台电脑前的人自己操作，帮助者无法操作。",
    ),
    ("New help ID", "换一个帮助 ID"),
    (
        "That PC is locked. Type the password of its account to show that it is you (this does not unlock it: unlock it on its own screen then).",
        "那台电脑已锁定。请输入它的账户密码来验证身份（这不会解锁它：之后请在它的锁屏上解锁）。",
    ),
    (
        "Nobody is signed in on that PC. Type the password of the account that set up Queqiao there to show that it is you.",
        "那台电脑上没有人登录。请输入在那里设置 Queqiao 的账户的密码来验证身份。",
    ),
    (
        "That PC is locked: only the person there can unlock it.",
        "那台电脑已锁定：只有那台电脑前的人才能解锁。",
    ),
    ("Queqiao - {device} is locked", "鹊桥 - {device} 已锁定"),
    (
        "Wrong password: {tries} tries left.",
        "密码错误，还可以再试 {tries} 次。",
    ),
    ("Checking...", "正在验证……"),
    (
        "A new device, {name}, logged in to your account. If that was not you, change your password and take it out of the account.",
        "新设备 {name} 登录了你的账号。如果不是你本人，请修改密码并把它从账号中移除。",
    ),
    (
        "{name} logged in again with a new device key. If that was not you, change your password and take it out of the account.",
        "{name} 用新的设备密钥重新登录了你的账号。如果不是你本人，请修改密码并把它从账号中移除。",
    ),
    (
        "{server} has another certificate: its fingerprint begins {actual}, the one entered {pinned}. Check the fingerprint with whoever runs the server.",
        "{server} 的证书与填写的不符：它的指纹以 {actual} 开头，填写的以 {pinned} 开头。请向服务器的管理者核对指纹。",
    ),
    // The main window's device page (2026-11-23).
    ("My devices", "我的设备"),
    ("No other devices yet.", "还没有其他设备。"),
    ("Send files", "发送文件"),
    ("Command line", "命令行"),
    ("More", "更多"),
    ("Recent connections", "最近连接"),
    (
        "No connections from this PC yet.",
        "这台电脑还没有连接过它。",
    ),
    (
        "Sessions from this PC to your other devices are listed on their pages.",
        "这台电脑连接其他设备的记录，显示在那些设备的页面上。",
    ),
    ("Online: you can connect now.", "在线：现在就可以连接。"),
    (
        "Offline: a device of yours on its network can wake it.",
        "离线：它所在网络里你的另一台设备可以唤醒它。",
    ),
    (
        "This PC: your other devices can control it.",
        "本机：你的其他设备可以控制它。",
    ),
    ("Today {time}", "今天 {time}"),
    ("under a minute", "不到一分钟"),
    ("{minutes} min", "{minutes} 分钟"),
    ("{hours} h {minutes} min", "{hours} 小时 {minutes} 分钟"),
    ("Send files...", "发送文件……"),
    ("Send files to {name}", "发送文件到 {name}"),
    ("All files", "所有文件"),
    // The session window's bar and card of figures.
    ("Full screen", "全屏"),
    ("Figures", "数据"),
    ("Session figures", "会话数据"),
    ("Direct", "直连"),
    ("Relayed", "中转"),
    ("Protocol", "协议"),
    // The relay a session goes through, by its place (relay_place).
    ("Relay", "中转服务器"),
    ("Beijing", "北京"),
    ("Shanghai", "上海"),
    ("Guangzhou", "广州"),
    ("Heyuan", "河源"),
    ("Shenzhen", "深圳"),
    ("Chengdu", "成都"),
    ("Chongqing", "重庆"),
    ("Hangzhou", "杭州"),
    ("Wulanchabu", "乌兰察布"),
    ("Nanjing", "南京"),
    ("Wuhan", "武汉"),
    ("Xian", "西安"),
    ("Qingdao", "青岛"),
    ("Hong Kong", "香港"),
    ("Los Angeles", "洛杉矶"),
    ("Taipei", "台北"),
    ("Tokyo", "东京"),
    ("Seoul", "首尔"),
    ("Singapore", "新加坡"),
    ("Data", "码率"),
    ("Codec", "编码"),
    ("Encoding", "编码"),
    ("Decoding", "解码"),
    ("Picture", "画面"),
    ("Time", "时长"),
    // The session bar and its control center (2026-11-25).
    ("File transfer", "文件传输"),
    ("Control center", "控制中心"),
    ("Screen", "屏幕"),
    ("Next screen", "切换下一个屏幕"),
    ("Previous screen", "切换上一个屏幕"),
    ("Window", "窗口"),
    ("Sound", "声音"),
    ("Security", "安全"),
    ("Input", "外设"),
    ("Tools", "工具"),
    ("End session", "结束远控"),
    ("That PC's screens", "那台电脑的屏幕"),
    ("One screen", "一个屏幕"),
    ("Quality", "画质"),
    ("Fewer bits: for slow networks.", "码率更低：适合慢速网络。"),
    (
        "As many bits as the picture's size wants.",
        "按画面大小所需的码率。",
    ),
    ("Twice the bits: sharp text.", "两倍码率：文字清晰。"),
    (
        "On where both PCs can: text in its true colours.",
        "两台电脑都支持时自动开启：文字颜色准确。",
    ),
    (
        "Smooth gradients; both PCs must handle it.",
        "渐变更平滑；两台电脑都须支持。",
    ),
    (
        "Off: that PC sends no sound at all.",
        "关闭后，那台电脑不再发送声音。",
    ),
    ("Volume here", "本机音量"),
    (
        "Lock that PC when the session ends",
        "远程结束后锁定被控端",
    ),
    (
        "Its screen locks as soon as you leave.",
        "你离开后，它立即锁屏。",
    ),
    (
        "People at that PC see a dark screen, and their keyboard and mouse do nothing; you still see everything.",
        "那台电脑前的人只看到黑屏，键盘和鼠标也不起作用；你仍能看到全部画面。",
    ),
    (
        "Its sound still comes to you; the room there stays quiet.",
        "你仍能听到它的声音，那边保持安静。",
    ),
    (
        "Restore that PC's sound settings when the session ends",
        "恢复被控端声音设置",
    ),
    (
        "Off: speakers muted from here stay muted after you leave.",
        "关闭后，从这里静音的扬声器在你离开后仍保持静音。",
    ),
    ("Lock that PC now", "立即锁定那台电脑"),
    ("Keyboard", "键盘"),
    (
        "Send system shortcuts to that PC",
        "发送系统快捷键到那台电脑",
    ),
    (
        "Win, Alt+Tab and the like go to that PC while this window is in front.",
        "此窗口在前台时，Win、Alt+Tab 等快捷键发送到那台电脑。",
    ),
    ("Mouse", "鼠标"),
    (
        "The pointer here takes the shape it has there.",
        "本机指针显示为那台电脑上的形状。",
    ),
    ("Game mouse", "游戏鼠标"),
    (
        "The pointer stays in the window and sends movement: for games that turn the view.",
        "指针留在窗口内，只发送移动量：适合转动视角的游戏。",
    ),
    ("Microphone", "麦克风"),
    (
        "Programs there hear this PC's microphone.",
        "那台电脑上的程序能听到本机的麦克风。",
    ),
    (
        "Make it that PC's default microphone",
        "设为被控端的默认麦克风",
    ),
    (
        "While it is sent, programs there that use the default microphone hear it; the old default comes back when it stops.",
        "发送期间，那里使用默认麦克风的程序都能听到；停止后恢复原来的默认麦克风。",
    ),
    ("Microphone off", "麦克风已关闭"),
    ("Microphone on", "麦克风已开启"),
    ("Microphone in use", "麦克风使用中"),
    ("a program", "某个程序"),
    (
        "On that PC, {programs} can hear your microphone.",
        "那台电脑上，{programs} 能听到你的麦克风。",
    ),
    (
        "On that PC, {programs} still records from \"{microphone}\", not from your microphone: restart it there and it takes yours.",
        "那台电脑上，{programs} 仍在从“{microphone}”录音，而不是你的麦克风：在那里重新启动它，它就会改用你的麦克风。",
    ),
    (
        "On that PC, {programs} still records from \"{microphone}\", not from your microphone: choose the virtual microphone in it there.",
        "那台电脑上，{programs} 仍在从“{microphone}”录音，而不是你的麦克风：请在那里的这个程序中选择虚拟麦克风。",
    ),
    ("Open a command line", "打开命令行"),
    ("Show the session's figures", "显示网络状态"),
    (
        "Direct or relayed, delay, frames, data and codec, at the bottom right.",
        "在右下角显示直连或中转、延迟、帧率、码率和编码。",
    ),
    // The control center's Network group (the user, 2026-11-29: a relay switch and a choice of relay server).
    ("Network", "网络"),
    ("Connection", "连接方式"),
    ("Connect via a relay server", "使用中转服务器连接"),
    (
        "Prefer direct, relay if needed.\nChanges reconnect this session.",
        "优先直连，失败时自动中转。\n切换后会立即重连。",
    ),
    (
        "Prefer direct, relay if needed.\nChanges apply next session.",
        "优先直连，失败时自动中转。\n更改从下次会话生效。",
    ),
    ("Relay server", "中转服务器"),
    (
        "Pick a relay near both devices\nwith enough bandwidth.",
        "选择离双方近、带宽充足的节点。",
    ),
    ("No relay server to choose from", "没有可选的中转服务器"),
    (
        "Not offered by the account now: the account server chooses instead.",
        "账号现在不提供它：改由账号服务器选择。",
    ),
    ("Relay-only mode is on.", "使用中转服务器连接：开。"),
    ("Relay-only mode is off.", "使用中转服务器连接：关。"),
    ("Relay server: automatic.", "中转服务器：自动。"),
    ("Relay server: {name}.", "中转服务器：{name}。"),
    ("The session reconnects with it.", "会话正按此重新连接。"),
    (
        "It applies from the next session (this one has no relay server).",
        "从下次会话起生效（本次会话没有中转服务器）。",
    ),
    // "Connect via a relay server" never gives way by itself (the security check of 2026-11-29, L-3).
    (
        "No relay server can carry a session to {name} now, and “Connect via a relay server” is on. Click {name} again within a minute to connect directly this once.",
        "现在没有中转服务器能承载到 {name} 的会话，而“使用中转服务器连接”已开启。一分钟内再次点击 {name}，可本次直接连接。",
    ),
    (
        "No relay server can carry this session now, and “Connect via a relay server” is on. In the device list, clicking the PC twice connects directly this once.",
        "现在没有中转服务器能承载此会话，而“使用中转服务器连接”已开启。在设备列表中连续点击该电脑两次，可本次直接连接。",
    ),
    (
        "Connected to {name} directly, this once (“Connect via a relay server” stays on).",
        "已直接连接到 {name}，仅本次（“使用中转服务器连接”仍开启）。",
    ),
    (
        "Only connect through a relay.\nChanges reconnect this session.",
        "只用中转，无可用节点时无法连接。\n切换后会立即重连。",
    ),
    (
        "Only connect through a relay.\nChanges apply next session.",
        "只用中转，无可用节点时无法连接。\n更改从下次会话生效。",
    ),
    // The file transfer window (2026-11-25).
    (
        "Queqiao - file transfer with {name}",
        "鹊桥 - 与 {name} 传输文件",
    ),
    ("That PC", "那台电脑"),
    ("Send →", "发送 →"),
    ("← Send", "← 发送"),
    ("Back", "后退"),
    ("Up", "上一级"),
    ("Refresh", "刷新"),
    ("Name", "名称"),
    ("Modified", "修改日期"),
    ("Type", "类型"),
    ("Size", "大小"),
    ("Folder", "文件夹"),
    ("Drive", "磁盘"),
    ("New folder", "新建文件夹"),
    ("Open", "打开"),
    ("Switch to control mode to use power actions.", "请先切换到控制模式，再进行电源操作。"),
    ("Restart {name}? Unsaved work may be lost.", "重启 {name}？未保存的工作可能丢失。"),
    ("Shut down {name}? Unsaved work may be lost.", "关闭 {name}？未保存的工作可能丢失。"),
    ("Device tools", "设备工具"),
    ("Remove from account", "从账号移除"),
    ("Restart", "重启"),
    ("Shut down", "关机"),
    ("Rename", "重命名"),
    ("Delete", "删除"),
    ("Send to {pc}", "发送到 {pc}"),
    (
        "Delete the folder \"{name}\" and everything in it on {pc}?",
        "删除 {pc} 上的文件夹“{name}”及其中的全部内容？",
    ),
    ("Delete \"{name}\" on {pc}?", "删除 {pc} 上的“{name}”？"),
    (
        "Delete these {count} items on {pc}?",
        "删除 {pc} 上的这 {count} 项？",
    ),
    (
        "This cannot be undone: nothing goes to the Recycle Bin or the Trash.",
        "此操作无法撤销：不会移到回收站。",
    ),
    ("{count} items", "{count} 项"),
    ("Port mapping...", "端口映射……"),
    ("Switch to remote control", "切换到远程控制"),
    ("Viewing mode", "观看模式"),
    ("End viewing session", "结束观看"),
    ("Pan picture", "拖动浏览"),
    ("Zoom in", "放大"),
    ("Zoom out", "缩小"),
    ("Hide viewing toolbar", "隐藏观看工具栏"),
    ("Show viewing toolbar", "显示观看工具栏"),
    ("Annotate picture", "批注"),
    ("Port mapping", "端口映射"),
    ("Connected", "已连接"),
    ("Connecting…", "连接中…"),
    ("Add rule", "添加规则"),
    ("No mapping rules yet", "暂无映射规则"),
    ("Add mapping rule", "添加映射规则"),
    ("Target address", "目标地址"),
    ("Target port", "目标端口"),
    ("Add and enable", "添加并启用"),
    ("Local endpoint", "本机地址"),
    ("Open connections", "当前连接数"),
    ("Listening", "正在监听"),
    ("Remove rule", "移除规则"),
    ("Close mapping window?", "关闭端口映射窗口？"),
    ("Running in the background keeps current connections open. Stopping all mappings disconnects them and removes this session’s rules.", "选择后台运行会保留当前连接。停止全部映射会断开连接并移除本次会话的所有规则。"),
    ("Stop all mappings", "停止全部映射"),
    ("Run in background", "后台运行"),
    ("Enter a target port from 1 to 65535.", "请输入 1 到 65535 之间的目标端口。"),
    ("Enter an IP address or hostname without a port.", "请输入 IP 地址或主机名，端口请填在下方。"),
    ("TCP port mapping · {name}", "TCP 端口映射 · {name}"),
    ("Local port (0 = automatic)", "本机端口（0 为自动分配）"),
    ("Local port (0 = auto)", "本机端口（0 为自动）"),
    ("Target port or host:port", "目标端口或地址:端口"),
    ("Add mapping", "添加映射"),
    ("Remove selected", "移除选中映射"),
    ("Mappings stay active until removed or the session ends.", "关闭此窗口后映射继续运行，移除映射或结束会话即可停止。"),
    ("Waiting for the device to connect…", "正在等待设备连接……"),
    ("Enter a target such as 8080 or nas.local:443.", "请输入目标，例如 8080 或 nas.local:443。"),
    ("{local} → {target}  ({count} open)", "{local} → {target}  （{count} 个连接）"),
    ("Add a port mapping...", "添加端口映射……"),
    (
        "{local} → {target} on that PC ({count} open): remove",
        "{local} → 那台电脑的 {target}（{count} 个连接）：移除",
    ),
    (
        "Where it leads: a port of that PC (22), or an address and port that PC reaches (192.168.1.5:80):",
        "映射到哪里：那台电脑的端口（如 22），或那台电脑能访问的地址和端口（如 192.168.1.5:80）：",
    ),
    (
        "The port on this PC programs connect to (0: any free one):",
        "这台电脑上供程序连接的端口（0：任选一个空闲端口）：",
    ),
    (
        "{port} is not a port (0 to 65535)",
        "{port} 不是端口号（0 到 65535）",
    ),
    (
        "Programs on this PC connect to {local}: it leads to {target} on that PC.",
        "这台电脑上的程序连接 {local}，即可到达那台电脑的 {target}。",
    ),
    ("Counting...", "正在计算……"),
    (
        "{name}: {size}; files: {files}, folders: {folders}",
        "{name}：{size}，{files} 个文件，{folders} 个文件夹",
    ),
    (
        "{name}: at least {size}; files: {files}, folders: {folders} (it holds too many to count them all)",
        "{name}：至少 {size}，{files} 个文件，{folders} 个文件夹（内容太多，未全部计算）",
    ),
    ("This PC's places", "这台电脑的常用位置"),
    ("That PC's places", "那台电脑的常用位置"),
    ("Reading...", "正在读取……"),
    (
        "That PC did not answer: its Queqiao may be older than this one.",
        "那台电脑没有回应：它的鹊桥可能比这台的旧。",
    ),
    ("Status", "状态"),
    ("From", "发送路径"),
    ("To", "接收路径"),
    ("Pause all", "全部暂停"),
    ("Start all", "全部开始"),
    ("Cancel all", "全部取消"),
    ("Clear finished", "清除已完成"),
    ("Waiting", "等待中"),
    ("Paused", "已暂停"),
    ("Sent", "已发送"),
    ("Received", "已接收"),
    ("Failed", "失败"),
    ("Cancelled", "已取消"),
    ("{count} done", "已完成 {count} 项"),
    (
        "Nothing sent yet: check files and press Send, or drop files here.",
        "尚未传输：勾选文件后点“发送”，或把文件拖到这里。",
    ),
    (
        "Nothing sent yet: check files and press Send.",
        "尚未传输：勾选文件后点“发送”。",
    ),
    ("Downloads/Queqiao", "下载/Queqiao"),
    ("Show in folder", "在文件夹中显示"),
    ("Pause", "暂停"),
    ("Resume", "继续"),
    ("Remove from the list", "从列表中移除"),
    // Settings, as tabs of cards (settings.rs), and the display language.
    ("Same as the system", "跟随系统"),
    ("General", "常规"),
    ("When controlled", "被控"),
    ("Display language", "显示语言"),
    (
        "The language of Queqiao's windows on this PC.",
        "这台电脑上鹊桥各个窗口使用的语言。",
    ),
    (
        "Queqiao starts with this PC, so your devices can reach it.",
        "开机后自动运行鹊桥，你的设备随时可以连接这台电脑。",
    ),
    ("Version", "版本"),
    ("Queqiao {version}", "鹊桥 {version}"),
    ("Wake-on-LAN", "网络唤醒"),
    (
        "Whether your other devices can wake this PC when it sleeps or is off.",
        "检查你的其他设备能否在这台电脑睡眠或关机时把它唤醒。",
    ),
    ("Check...", "检查..."),
    ("Remove", "移除"),
    ("Set...", "设置..."),
    (
        "Your other devices, logged in to the same account, can connect to it.",
        "登录同一账号的其他设备可以连接这台电脑。",
    ),
    (
        "Someone at this PC allows or declines each session first.",
        "每次远控前，先由这台电脑前的人允许或拒绝。",
    ),
    ("How remote assistance starts", "远程帮助的确认方式"),
    (
        "Files can go both ways during remote assistance.",
        "被他人远程协助时，可以双向传输文件。",
    ),
    ("Settings password", "设置密码"),
    (
        "These settings, logging out and quitting ask for it.",
        "更改这些设置、退出登录和退出鹊桥时需要输入它。",
    ),
    (
        "Copy on one PC and paste on the other, both ways.",
        "在一台电脑上复制，在另一台上粘贴，双向可用。",
    ),
    (
        "Files can be sent to this PC, and taken from it, in a session.",
        "远控中可以向这台电脑发送文件，也可以从它取文件。",
    ),
    (
        "Your devices can open a command line on this PC, and reach programs on it and its network (port mapping).",
        "你的设备可以在这台电脑上打开命令行，并通过端口映射访问它及其网络上的程序。",
    ),
    (
        "This PC locks as soon as a session ends.",
        "远控一结束，这台电脑立即锁定。",
    ),
    ("Shortcuts of the session window", "远控窗口的快捷键"),
    (
        "Pressed in a session, these work on this PC and never go to the other PC.",
        "远控中按下时只在本机生效，不会发送到被控端。",
    ),
    ("Restore the default keys", "还原默认按键"),
    ("Full screen or back to a window", "远控窗口全屏/窗口化"),
    ("Game mouse on or off", "开启/关闭游戏鼠标"),
    ("That PC's previous screen", "切换到那台电脑的上一个屏幕"),
    ("That PC's next screen", "切换到那台电脑的下一个屏幕"),
    (
        "Boss key: hide the session window and its sound at once",
        "老板键：立即隐藏远控窗口和声音",
    ),
    ("On", "开"),
    ("Off", "关"),
    ("Not set", "未设置"),
    ("Change", "修改"),
    // One device controls a PC at a time (the user, 2026-11-26).
    ("Being controlled", "被控中"),
    (
        "A device on your account is currently controlling this computer.",
        "当前有本账号设备正在控制此电脑。",
    ),
    ("Disconnect", "断开远控"),
    ("Take Control", "接管设备"),
    (
        "Taking control will disconnect {device}. Do you want to continue?",
        "接管设备后将断开 {device} 的远程控制。是否继续？",
    ),
    (
        "{device}, a device of your account, took over control of this PC.",
        "本账号设备 {device} 已接管此电脑。",
    ),
    (
        "The connection to {name} was lost and could not be made again.",
        "与 {name} 的连接已断开，重新连接未成功。",
    ),
    (
        "{name} is already open in its own window.",
        "{name} 已在自己的窗口中打开。",
    ),
    (
        "{device} connected to this PC again, so this session has ended.",
        "{device} 已重新连接此电脑，此次会话已结束。",
    ),
    (
        "{device}, a device of your account, ended this remote control session.",
        "本账号设备 {device} 已断开此次远程控制。",
    ),
    (
        "{controller} is controlling {device} now.",
        "{controller} 正在控制 {device}。",
    ),
    (
        "{device} is in a session with someone helping from another account.",
        "{device} 正在接受其他账号的远程协助。",
    ),
    (
        "{device} stays with the device controlling it.",
        "{device} 仍由当前控制它的设备控制。",
    ),
    // The login form (2026-11-26), and its sign-up page (2026-11-27).
    ("Server key (SHA-256)", "服务器密钥 (SHA-256)"),
    ("Log in to your account", "登录你的账号"),
    ("Create a new account", "注册新账号"),
    ("Repeat the password", "再次输入密码"),
    ("Create account", "注册"),
    ("No account yet? Create one", "还没有账号？注册一个"),
    ("Already have an account? Log in", "已有账号？去登录"),
    (
        "A user name has 3 to 32 letters, digits, dots, dashes or underscores, and starts with a letter or digit.",
        "用户名由 3 到 32 个字母、数字、点、短横线或下划线组成，并以字母或数字开头。",
    ),
    (
        "A password has 8 to 128 characters and is not the user name.",
        "密码为 8 到 128 个字符，且不能与用户名相同。",
    ),
    (
        "© 2026 GuoWQ222. All rights reserved.",
        "© 2026 GuoWQ222 版权所有",
    ),
    (
        "Please fill in the server and its key.",
        "请填写服务器及其密钥。",
    ),
    (
        "Please enter a user name and a password.",
        "请输入用户名和密码。",
    ),
    // Drawing on that PC's screen (annotation, 2026-11-28): the session window's drawing mode, and the agent's answers.
    ("Draw on that PC's screen", "在那台电脑的屏幕上标注"),
    ("Clear drawings", "清除标注"),
    ("Pen colour", "画笔颜色"),
    ("Red pen", "红色画笔"),
    ("Yellow pen", "黄色画笔"),
    ("Green pen", "绿色画笔"),
    ("Blue pen", "蓝色画笔"),
    ("Drawing", "标注"),
    (
        "Your mouse draws on that PC's screen for the person there instead of controlling it; keys still go there. Esc ends it, and the drawings go with it.",
        "鼠标在那台电脑的屏幕上画给对方看，而不再控制它；键盘照常输入。按 Esc 结束，标注随之清除。",
    ),
    (
        "Drawing on that PC's screen: Esc ends it.",
        "正在那台电脑的屏幕上标注：按 Esc 结束。",
    ),
    (
        "That PC's Queqiao cannot show drawings (it may be an older version): drawing ended.",
        "那台电脑上的鹊桥无法显示标注（可能版本较旧）：已结束标注。",
    ),
    (
        "Drawing on the screen is not possible on Wayland yet.",
        "Wayland 下暂不支持在屏幕上标注。",
    ),
    (
        "That PC is locked: drawing waits until it is unlocked.",
        "那台电脑已锁定：解锁后才能标注。",
    ),
    (
        "That PC shows its sign-in, lock or UAC screen: drawing waits until it is gone.",
        "那台电脑正显示登录、锁屏或 UAC 界面：该界面消失后才能标注。",
    ),
    (
        "Drawing cannot be shown on that PC's screen: {error}",
        "无法在那台电脑的屏幕上显示标注：{error}",
    ),
    // macOS: the keyboard options and the system permissions (Settings).
    ("System permissions", "系统权限"),
    (
        "Send the system's shortcuts to the other PC",
        "将系统快捷键发送到另一台电脑",
    ),
    (
        "Cmd+Tab, Cmd+Space and Mission Control's keys go to that PC while its window is in front. Needs Accessibility and Input Monitoring (System permissions).",
        "会话窗口在前台时，Cmd+Tab、Cmd+Space 和调度中心的按键发送到那台电脑。需要“辅助功能”和“输入监控”权限（见“系统权限”）。",
    ),
    ("Use Mac shortcuts", "使用 Mac 快捷键"),
    (
        "On Windows and Linux, Cmd+C, V, X, Z, A and F use Ctrl. A remote Mac uses Command.",
        "控制 Windows 和 Linux 时，Cmd+C、V、X、Z、A 和 F 会使用 Ctrl。控制 Mac 时使用 Command。",
    ),
    ("The Command key on that PC", "Command 键在那台电脑上是"),
    (
        "Option is Alt there; Delete is Backspace, Fn+Delete is Delete.",
        "Option 键是 Alt；Delete 键是退格键，Fn+Delete 是删除键。",
    ),
    ("Ctrl", "Ctrl"),
    ("The Windows key", "Windows 键"),
    ("Screen & System Audio Recording", "录屏与系统录音"),
    (
        "Needed for this Mac to be seen and controlled.",
        "这台 Mac 被查看和控制时需要。",
    ),
    ("Accessibility", "辅助功能"),
    (
        "Needed for the keyboard and mouse of whoever controls this Mac, and for sending the system's shortcuts to another PC.",
        "控制这台 Mac 的键盘和鼠标需要，向另一台电脑发送系统快捷键也需要。",
    ),
    ("Input Monitoring", "输入监控"),
    (
        "Needed for sending the system's shortcuts (Cmd+Tab, Cmd+Space) to the PC you control.",
        "向你控制的电脑发送系统快捷键（Cmd+Tab、Cmd+Space）时需要。",
    ),
    (
        "Needed for talking to the PC you control through its microphone.",
        "通过麦克风向你控制的电脑说话时需要。",
    ),
    ("Full Disk Access", "完全磁盘访问权限"),
    (
        "Optional: files can be sent from and to every folder without macOS asking each time.",
        "可选：文件可以从任何文件夹发送或接收到任何文件夹，macOS 不再每次询问。",
    ),
    (
        "{purpose} Turn Queqiao on in the list, then restart Queqiao.",
        "{purpose}请在列表中打开 Queqiao，然后重新启动 Queqiao。",
    ),
    (
        "{purpose} Turn Queqiao on in the list.",
        "{purpose}请在列表中打开 Queqiao。",
    ),
    ("Open...", "打开..."),
    (
        "{purpose} Turn Queqiao on in the list: Queqiao restarts by itself.",
        "{purpose}请在列表中打开 Queqiao：Queqiao 会自动重新启动。",
    ),
    (
        "Allow everything Queqiao uses",
        "允许 Queqiao 用到的全部权限",
    ),
    (
        "System Settings shows each list in turn: switch Queqiao on in each.",
        "系统设置会依次打开每个列表：在每个列表中打开 Queqiao。",
    ),
    ("All allowed.", "已全部允许。"),
    ("Allow all...", "全部允许..."),
    ("Allowed", "已允许"),
    ("Not allowed", "未允许"),
    ("Unknown", "未知"),
    ("Check in System Settings", "在系统设置中确认"),
    (
        "macOS does not expose this permission's status. Check Queqiao in System Settings.",
        "macOS 不提供此权限的状态，请在系统设置中确认鹊桥开关。",
    ),
    (
        "Send the system's shortcuts to that PC (Cmd+Tab, Cmd+Space)",
        "将系统快捷键发送到那台电脑（Cmd+Tab、Cmd+Space）",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relays_place_reads_as_words_and_in_chinese_where_known() {
        assert_eq!(relay_place_in("shanghai", Language::English), "Shanghai");
        assert_eq!(relay_place_in("hong-kong", Language::English), "Hong Kong");
        assert_eq!(relay_place_in("shanghai", Language::Chinese), "上海");
        assert_eq!(relay_place_in("hangzhou", Language::Chinese), "杭州");
        assert_eq!(relay_place_in("wulanchabu", Language::Chinese), "乌兰察布");
        assert_eq!(relay_place_in("Wulanchabu", Language::English), "乌兰察布");
        assert_eq!(relay_place_in("heyuan", Language::Chinese), "河源");
        assert_eq!(relay_place_in("heyuan", Language::English), "河源");
        assert_eq!(relay_place_in("河源", Language::English), "河源");
        assert_eq!(relay_place_in("hong_kong", Language::Chinese), "香港");
        // A place the table does not have stays as written; no name, nothing.
        assert_eq!(relay_place_in("frankfurt", Language::Chinese), "Frankfurt");
        assert_eq!(relay_place_in("", Language::English), "");
        // A numbered server keeps its place's name: "los-angeles-2" is Los Angeles 2, 洛杉矶 2.
        assert_eq!(
            relay_place_in("los-angeles-2", Language::English),
            "Los Angeles 2"
        );
        assert_eq!(
            relay_place_in("los-angeles-1", Language::Chinese),
            "洛杉矶 1"
        );
        assert_eq!(relay_place_in("los-angeles", Language::Chinese), "洛杉矶");
        assert_eq!(relay_place_in("shanghai-2", Language::Chinese), "上海 2");
        for (name, expected) in [
            ("北京4", "北京 4"),
            ("广州2", "广州 2"),
            ("guangzhou-2", "广州 2"),
            ("广州3", "广州 3"),
            ("武汉2", "武汉 2"),
            ("Chengdu2", "成都 2"),
            ("Shanghai2", "上海 2"),
            ("Hongkong3", "香港 3"),
            ("香港 3", "香港 3"),
        ] {
            assert_eq!(relay_place_in(name, Language::Chinese), expected, "{name}");
        }
        assert_eq!(relay_place_in("2", Language::Chinese), "2");
    }

    fn placeholders(text: &str) -> Vec<&str> {
        let mut found: Vec<&str> = text
            .split('{')
            .skip(1)
            .filter_map(|rest| rest.split_once('}').map(|(name, _)| name))
            .collect();
        found.sort_unstable();
        found
    }

    #[test]
    fn chinese_session_menu_and_status_use_the_same_relay_terms() {
        for (key, expected) in [
            ("Relayed", "中转"),
            ("Direct", "直连"),
            ("Relay", "中转服务器"),
            ("Relay server", "中转服务器"),
            ("Connect via a relay server", "使用中转服务器连接"),
        ] {
            assert_eq!(translate(key, Language::Chinese), expected);
        }
    }
    #[test]
    fn translations_are_unique_and_keep_their_placeholders() {
        for (index, (english, chinese)) in CHINESE.iter().enumerate() {
            assert!(
                CHINESE[..index].iter().all(|(other, _)| other != english),
                "translated twice: {english}"
            );
            assert_eq!(placeholders(english), placeholders(chinese), "{english}");
        }
    }

    #[test]
    fn the_language_choice_is_kept_as_a_word() {
        for choice in LanguageChoice::ALL {
            assert_eq!(LanguageChoice::from_word(choice.word()), Some(choice));
            assert_eq!(
                LanguageChoice::from_word(&format!(
                    "{}
",
                    choice.word()
                )),
                Some(choice)
            );
        }
        assert_eq!(LanguageChoice::from_word("fr"), None);
        assert_eq!(LanguageChoice::English.label(), "English");
        assert_eq!(LanguageChoice::Chinese.label(), "简体中文");
    }

    #[test]
    fn a_saved_language_choice_wins_over_the_launch_override() {
        assert_eq!(
            resolve_language(Some(LanguageChoice::English), Some("zh"), Language::Chinese),
            Language::English
        );
        assert_eq!(
            resolve_language(Some(LanguageChoice::Chinese), Some("en"), Language::English),
            Language::Chinese
        );
        assert_eq!(
            resolve_language(Some(LanguageChoice::System), Some("en"), Language::Chinese),
            Language::Chinese
        );
        assert_eq!(
            resolve_language(None, Some("zh"), Language::English),
            Language::Chinese
        );
        assert_eq!(
            resolve_language(None, None, Language::English),
            Language::English
        );
    }

    #[test]
    fn texts_are_translated_and_filled() {
        assert_eq!(translate("Allow", Language::Chinese), "允许");
        assert_eq!(translate("Allow", Language::English), "Allow");
        // Without a translation: English.
        assert_eq!(translate("no such text", Language::Chinese), "no such text");
        assert_eq!(
            fill(
                translate("{viewer} is controlling this PC", Language::Chinese),
                &[("viewer", "LAPTOP")]
            ),
            "LAPTOP 正在控制这台电脑"
        );
    }
}
