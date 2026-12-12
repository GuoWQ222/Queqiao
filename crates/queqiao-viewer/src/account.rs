//! The viewer with an account (M3), on every system (docs/LINUX.md step 5): the login form (once; the login is then
//! saved), the account's devices (double-click one to control it), help for someone of another account, and for
//! tests and scripts --device, --list, --logout and --ui-test. The session itself is session.rs; what differs between
//! the systems comes through `platform` (win.rs, linux.rs).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use queqiao_account::{
    Account, AccountEvent, ClientMessage, Device, DeviceIdentity, DeviceNotes, Role as AccountRole,
    SavedLogin, new_session_id,
};
use queqiao_capture::{Context, Device as Gpu};
use queqiao_core::text::{tr, tr_known, trf};
use queqiao_core::viewer_settings::RelayChoice;
use queqiao_display::{
    DeviceList, DeviceRow, HelpAction, HelpForm, ListAction, LoginAction, LoginFields, LoginForm,
    ask_text, confirm, popup_menu,
};
use queqiao_transport::{Addresses, Peer, Role, Signaling, busy_controller};

use crate::options::*;
use crate::platform;
use crate::session::*;
pub(crate) fn run_account(options: &Options, lines: &mut Vec<String>) -> Result<bool, String> {
    #[cfg(windows)]
    let started = Instant::now();
    // The main window can launch another viewer while the first is waiting for consent.
    #[cfg(windows)]
    let attempt = if options.help_go && (options.help_id.is_some() || options.may_ask()) {
        let Some(attempt) = crate::help_attempt::Attempt::begin(options.help_id.as_deref(), lines)
        else {
            return Ok(true);
        };
        attempt
    } else {
        crate::help_attempt::Attempt::default()
    };
    #[cfg(windows)]
    let show_error = || attempt.show_error();
    #[cfg(not(windows))]
    let show_error = queqiao_display::show_help_error;
    let refused = |message: &str, lines: &mut Vec<String>| {
        help_refused(options, message, lines, show_error)
    };
    // Never echo a malformed invitation (it may include a verification code).
    if options.help_go && options.help_id.is_none() {
        return refused("wrong help ID or code", lines);
    }
    let mut identity = match &options.test_device {
        Some(label) => DeviceIdentity::in_memory(label),
        None => DeviceIdentity::load_or_create(),
    }
    .map_err(|e| e.to_string())?;
    let mut login = SavedLogin::load(AccountRole::Viewer).unwrap_or_default();
    if let Some(server) = &options.server {
        if login.server != *server {
            login.refresh_token = None;
        }
        login.server = server.clone();
    }
    if let Some(pin) = &options.pin {
        login.pin = pin.clone();
    }
    let pictures = (options.ui_test.is_some() || options.test_submit_help).then(|| {
        options
            .report
            .as_ref()
            .and_then(|report| report.parent())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    });
    // Opened by the main window (Connect, Send files, Command line): this PC's other viewers' setups first.
    // One window per device (window_claim.rs): started by the main window for a device whose window is open (or still
    // connecting), this viewer hands its click to that window and ends, before it logs in.
    let claim = match (&options.device, options.opened) {
        (Some(device), true) => match crate::window_claim::claim(
            device,
            crate::window_claim::Ask::of(options.then),
            lines,
        ) {
            Some(claim) => Some(claim),
            None => return Ok(true),
        },
        _ => None,
    };
    // Claim first so a second click cannot show another session window.
    #[cfg(windows)]
    let mut opening = crate::opening::Opening::new(options, started, lines)?;
    #[cfg(windows)]
    let gpu_job = opening.as_ref().and_then(|_| {
        std::thread::Builder::new()
            .name("queqiao-viewer-gpu".into())
            .spawn(platform::create_device)
            .ok()
    });
    #[cfg(windows)]
    let cancel = opening.as_ref().map(|o| o.cancelled.clone());
    #[cfg(not(windows))]
    let cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>> = None;
    let mut sign_in = || {
        let cancelled = || {
            cancel
                .as_ref()
                .is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed))
        };
        let turn = (options.opened && options.test_device.is_none())
            .then(|| setup_turn(lines, &cancelled));
        if cancelled() {
            return Ok((turn, None));
        }
        let account = log_in(
            options,
            &mut login,
            &mut identity,
            pictures.as_deref(),
            lines,
        )?;
        Ok::<_, String>((turn, account))
    };
    #[cfg(windows)]
    let Some(signed_in) = crate::opening::during(&mut opening, &mut sign_in) else {
        return Ok(true);
    };
    #[cfg(not(windows))]
    let signed_in = sign_in();
    let (mut turn, Some(mut account)) = signed_in? else {
        lines.push("the login form was closed".into());
        return Ok(true);
    };
    if let Some(cancel) = cancel {
        account.cancel_setup_on(cancel);
    }
    if options.test_device.is_none() {
        login.save(AccountRole::Viewer).map_err(|e| e.to_string())?;
    }
    if let Some(device) = &options.trust_new_key {
        account.trust_new_key(device).map_err(|e| e.to_string())?;
        lines.push(format!("the key of device {device} will be pinned anew"));
    }
    lines.push(format!(
        "logged in as {} at {} (route: {}); this device: {} ({})",
        account.user,
        login.server,
        account.route(),
        identity.name,
        identity.id
    ));
    if options.logout {
        account.send(ClientMessage::Logout);
        login.refresh_token = None;
        if options.test_device.is_none() {
            login.save(AccountRole::Viewer).map_err(|e| e.to_string())?;
        }
        lines.push("logged out: the saved login is deleted here and revoked on the server".into());
        return Ok(true);
    }
    if let Some(key) = &options.remove_device {
        let found = account
            .devices
            .iter()
            .find(|d| d.id == *key || d.name.eq_ignore_ascii_case(key))
            .map(|d| d.id.clone())
            .ok_or_else(|| format!("{key} is not on the account"))?;
        account.remove_device(&found);
        std::thread::sleep(Duration::from_millis(800));
        lines.push(format!("removed {found} from the account"));
        return Ok(true);
    }
    // Tests: the main window's "Disconnect" for that device (the session controlling it ends).
    if let Some(key) = &options.end_control {
        let found = account
            .devices
            .iter()
            .find(|d| d.id == *key || d.name.eq_ignore_ascii_case(key))
            .map(|d| d.id.clone())
            .ok_or_else(|| format!("{key} is not on the account"))?;
        account.end_control(&found).map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(800));
        lines.push(format!("asked to end the session controlling {found}"));
        return Ok(true);
    }
    if options.list {
        // As the device list shows them (phones left out: nobody controls one), then the phones on a line of their own.
        for device in account.devices.iter().filter(|d| !d.is_phone()) {
            let state = if device.controllable {
                "online"
            } else {
                "offline"
            };
            let own = if device.id == account.device_id {
                ", this device"
            } else {
                ""
            };
            let controlled = if device.controlled_by.is_empty() {
                String::new()
            } else {
                format!(", controlled by {}", device.controlled_by)
            };
            lines.push(format!(
                "device {} ({}): {state}{own}{controlled}",
                device.name, device.id
            ));
        }
        let phones: Vec<String> = account
            .devices
            .iter()
            .filter(|d| d.is_phone())
            .map(|d| format!("{} ({}, {})", d.name, d.id, d.platform))
            .collect();
        if !phones.is_empty() {
            lines.push(format!(
                "phones on the account, not in the device list: {}",
                phones.join("; ")
            ));
        }
        return Ok(true);
    }
    #[cfg(windows)]
    let (device, context, gpu) = if let Some(job) = gpu_job {
        let Some(result) = crate::opening::during(&mut opening, || job.join()) else {
            return Ok(true);
        };
        result.map_err(|_| "viewer graphics initialization failed".to_string())??
    } else {
        platform::create_device()?
    };
    #[cfg(not(windows))]
    let (device, context, gpu) = platform::create_device()?;
    lines.push(format!("device: {gpu}"));
    if let (Some(first), Some(second)) = (&options.device, &options.also_device) {
        // Several sessions at once: each on a thread of its own, as from the device list.
        let mut running = Vec::new();
        for key in [first, second] {
            let target = wait_for_device(&mut account, key, Duration::from_secs(30))?;
            let (peer, started, _, mac_keyboard) = start_peer(
                &mut account,
                &target,
                options,
                Addresses::All,
                RelayChoice::load(),
                lines,
            )?;
            running.push((
                target.name.clone(),
                session_thread(
                    options,
                    peer,
                    started,
                    target.clone(),
                    mac_keyboard,
                    crate::link::unlinked(),
                    None,
                ),
            ));
        }
        let mut passed = true;
        for (at, (name, thread)) in running.into_iter().enumerate() {
            let (result, session_lines) = thread
                .join()
                .unwrap_or_else(|_| (Err("the session's thread failed".into()), Vec::new()));
            lines.extend(
                session_lines
                    .into_iter()
                    .map(|line| format!("{}| {line}", at + 1)),
            );
            match result {
                Ok(ok) => passed &= ok,
                Err(error) => {
                    passed = false;
                    lines.push(format!("{}| session with {name} failed: {error}", at + 1));
                }
            }
        }
        lines.push(format!("sessions at once: 2, all passed: {passed}"));
        return Ok(passed);
    }
    if let Some(key) = &options.device {
        let mut find = || wait_for_device(&mut account, key, Duration::from_secs(30));
        #[cfg(windows)]
        let Some(target) = crate::opening::during(&mut opening, &mut find) else {
            return Ok(true);
        };
        #[cfg(not(windows))]
        let target = find();
        let target = target?;
        return connect_to(
            &mut account,
            &target,
            options,
            &device,
            &context,
            ConnectVia::Devices,
            turn.take(),
            claim,
            #[cfg(windows)]
            opening,
            lines,
        );
    }
    if let Some(invite) = &options.invite {
        let Some(prefill) = queqiao_core::invitation::parse(invite) else {
            return refused("wrong help ID or code", lines);
        };
        lines.push(format!(
            "help: from the invitation link, help ID {}",
            prefill.0
        ));
        let Some(target) = ask_for_help_target(
            &mut account,
            Some(prefill),
            options,
            pictures.as_deref(),
            lines,
        ) else {
            lines.push("help: the form was closed".into());
            return Ok(!options.test_submit_help);
        };
        // A PC of another account: this PC's other addresses stay unknown to it.
        return connect_to(
            &mut account,
            &target,
            options,
            &device,
            &context,
            ConnectVia::Help,
            None,
            None,
            #[cfg(windows)]
            None,
            lines,
        );
    }
    if let Some(help_id) = &options.help_id {
        // --help-connect from the main window, or --help-id in a test.
        // Only the latter may omit the code and ask the person there to allow it.
        let code = options.help_code.as_deref().unwrap_or_default();
        let target = match account.request_help(help_id, code) {
            Ok(target) => target,
            Err(e) => return refused(&e.0, lines),
        };
        lines.push(format!("help granted: {} ({})", target.name, target.id));
        // A PC of another account: this PC's other addresses stay unknown to it.
        return connect_to(
            &mut account,
            &target,
            options,
            &device,
            &context,
            ConnectVia::Help,
            None,
            None,
            #[cfg(windows)]
            None,
            lines,
        );
    }
    device_list(
        options,
        &mut account,
        &mut login,
        &identity,
        &device,
        &context,
        pictures.as_deref(),
        lines,
    )
}

/// The account connection: with the password from the options, the saved login, or the login form.
/// None when the person closed the form.
fn log_in(
    options: &Options,
    login: &mut SavedLogin,
    identity: &mut DeviceIdentity,
    pictures: Option<&Path>,
    lines: &mut Vec<String>,
) -> Result<Option<Account>, String> {
    let given = options.user.as_deref().zip(options.password.as_deref());
    if options.ui_test.is_none() {
        if let Some((user, password)) = given {
            let account = if options.signup {
                Account::register(login, identity, AccountRole::Viewer, user, password)
            } else {
                Account::connect(login, identity, AccountRole::Viewer, Some((user, password)))
            };
            return account.map(Some).map_err(|e| e.to_string());
        }
        if login.refresh_token.is_some() && options.user.is_none() {
            match Account::connect(login, identity, AccountRole::Viewer, None) {
                Ok(account) => return Ok(Some(account)),
                Err(error) if !options.interactive() => return Err(error.0),
                Err(error) => {
                    lines.push(format!("the saved login was refused: {error}"));
                    login.refresh_token = None;
                }
            }
        }
        if !options.interactive() {
            return Err("not logged in: give --server, --pin, --user and --password once".into());
        }
    }

    let defaults = LoginFields {
        server: login.server.clone(),
        pin: login.pin.clone(),
        user: options.user.clone().unwrap_or_default(),
        password: String::new(),
    };
    let mut form = LoginForm::new(tr("Queqiao - log in"), &defaults)
        .map_err(|e| format!("login form: {}", platform::describe(e)))?;
    if options.ui_test.is_some() {
        // --signup: through the sign-up page.
        form.show_sign_up(options.signup);
        form.set_fields(&LoginFields {
            password: options.password.clone().unwrap_or_default(),
            ..defaults.clone()
        });
        settle(|| form.next(20).is_some());
        if let Some(folder) = pictures {
            form.save_picture(&folder.join("login.bmp"))
                .map_err(|e| format!("login picture: {e}"))?;
        }
        form.submit();
    }
    loop {
        match form.next(15) {
            Some(LoginAction::Cancel) => return Ok(None),
            Some(action @ (LoginAction::Submit(_) | LoginAction::SignUp(_))) => {
                // Two pages (the user, 2026-11-27): "Log in" logs in only; "Create account" makes one.
                let (fields, sign_up) = match action {
                    LoginAction::SignUp(fields) => (fields, true),
                    LoginAction::Submit(fields) => (fields, false),
                    LoginAction::Cancel => continue,
                };
                if let Some(missing) = queqiao_display::missing_login_field(&fields) {
                    form.set_status(missing);
                    continue;
                }
                if login.server != fields.server {
                    login.refresh_token = None;
                }
                login.server = fields.server.clone();
                login.pin = fields.pin.clone();
                form.set_busy(
                    true,
                    tr(if sign_up {
                        "Creating the account..."
                    } else {
                        "Logging in..."
                    }),
                );
                // In the background, so the form keeps responding.
                let (mut attempt, mut device) = (login.clone(), identity.clone());
                let worker = std::thread::spawn(move || {
                    let try_once = |attempt: &mut SavedLogin, device: &DeviceIdentity| {
                        if sign_up {
                            Account::register(
                                attempt,
                                device,
                                AccountRole::Viewer,
                                &fields.user,
                                &fields.password,
                            )
                        } else {
                            Account::connect(
                                attempt,
                                device,
                                AccountRole::Viewer,
                                Some((&fields.user, &fields.password)),
                            )
                        }
                    };
                    let mut result = try_once(&mut attempt, &device);
                    // This PC's device is another account's (logged out of it, it stays there, offline): a new device
                    // for this account (DeviceIdentity::renew).
                    let mut renewed = None;
                    if let Err(error) = &result
                        && queqiao_account::belongs_elsewhere(&error.0)
                        && let Ok(new) = device.renew()
                    {
                        device = new.clone();
                        renewed = Some(new);
                        result = try_once(&mut attempt, &device);
                    }
                    (result, attempt, renewed)
                });
                while !worker.is_finished() {
                    if let Some(LoginAction::Cancel) = form.next(15) {
                        return Ok(None);
                    }
                }
                let (result, attempt, renewed) = worker
                    .join()
                    .map_err(|_| "the login thread failed".to_string())?;
                if let Some(renewed) = renewed {
                    lines.push(format!(
                        "login: this PC's earlier device is another account's: a new device {}",
                        renewed.id
                    ));
                    *identity = renewed;
                }
                match result {
                    Ok(account) => {
                        *login = attempt;
                        if sign_up {
                            lines.push(format!("login: the account {} was made", account.user));
                        }
                        return Ok(Some(account));
                    }
                    Err(error) if options.ui_test.is_some() => return Err(error.0),
                    Err(error) => form.failed(&queqiao_account::login_refusal_text(&error.0)),
                }
            }
            None => {}
        }
    }
}

/// The device list: double-click (or select and press Connect) to control a device.
#[allow(clippy::too_many_arguments)]
fn device_list(
    options: &Options,
    account: &mut Account,
    login: &mut SavedLogin,
    identity: &DeviceIdentity,
    device: &Gpu,
    context: &Context,
    pictures: Option<&Path>,
    lines: &mut Vec<String>,
) -> Result<bool, String> {
    let heading = trf(
        "Signed in as {user}. Your devices:",
        &[("user", &account.user)],
    );
    let mut list = DeviceList::new(tr("Queqiao"), &heading)
        .map_err(|e| format!("device list: {}", platform::describe(e)))?;
    // The person's own names and favourites for the devices (kept on this PC only).
    let mut notes = DeviceNotes::load();
    list.set_rows(rows(&account.devices, &account.device_id, &notes));
    let (mut sessions, mut passed) = (0u32, true);
    let mut reconnect_at: Option<Instant> = None;
    let mut test_picked = false;
    // Sessions on their own threads: (the device's name, the thread, its link to the account for ICE restarts).
    type Running = (
        String,
        std::thread::JoinHandle<(Result<bool, String>, Vec<String>)>,
        crate::link::SessionLink,
    );
    let mut running: Vec<Running> = Vec::new();
    // "Always through a relay server" and no relay could carry a session (queqiao_transport::NO_RELAY): the PC asked
    // for and when. A click on it again within DIRECT_ONCE connects directly this once; the switch stays on and never
    // gives way by itself (the security check of 2026-11-29, L-3).
    let mut direct_once: Option<(String, Instant)> = None;
    let mut device_tool = None;
    let test_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        // Tools go through the same account checks and single-window claim as Connect.
        let (target, tool) = device_tool.take().unzip();
        let action = target.map(ListAction::Connect).or_else(|| list.next(15));
        match action {
            Some(ListAction::Closed) => break,
            Some(ListAction::More(id)) => {
                let name = account
                    .devices
                    .iter()
                    .find(|d| d.id == id)
                    .map_or(id.clone(), |d| d.name.clone());
                let favourite = notes.get(&id).favourite;
                let mut items = vec![
                    (1u16, tr("Rename..."), false),
                    (2, tr("Favourite"), favourite),
                    (3, tr("Remove from the account..."), false),
                ];
                if id != account.device_id && account.devices.iter().any(|d| d.id == id && d.controllable) {
                    items.insert(0, (4, tr("Port mapping"), false));
                    items.insert(0, (5, tr("Viewing mode"), false));
                }
                match popup_menu(list.hwnd(), &items) {
                    Some(1) => {
                        let current = notes.get(&id).remark;
                        if let Some(remark) = ask_text(
                            tr("Queqiao"),
                            &trf("A name of your own for {name}:", &[("name", &name)]),
                            &current,
                        ) {
                            let _ = notes.set_remark(&id, &remark);
                        }
                    }
                    Some(2) => {
                        let _ = notes.set_favourite(&id, !favourite);
                    }
                    Some(3) => {
                        let question = trf(
                            "Remove {name} from the account? Its saved login ends; it needs the password again to come back.",
                            &[("name", &name)],
                        );
                        if confirm(list.hwnd(), tr("Queqiao"), &question) {
                            account.remove_device(&id);
                        }
                    }
                    Some(4) => device_tool = Some((id, crate::options::Then::PortMapping)),
                    Some(5) => device_tool = Some((id, crate::options::Then::Watch)),
                    _ => {}
                }
                list.set_rows(rows(&account.devices, &account.device_id, &notes));
            }
            Some(ListAction::Wake(id)) => {
                // The server's answer (who sends the packet, or why not) comes as a notice or error.
                account.send(ClientMessage::Wake { device_id: id });
            }
            Some(ListAction::Help) => {
                list.set_enabled(false);
                if let Some(target) = ask_for_help_target(account, None, options, pictures, lines) {
                    sessions += 1;
                    match connect_to(
                        account,
                        &target,
                        options,
                        device,
                        context,
                        ConnectVia::Help,
                        None,
                        None,
                        #[cfg(windows)]
                        None,
                        lines,
                    ) {
                        Ok(ok) => {
                            passed &= ok;
                            list.set_status(&trf(
                                "The session with {name} has ended.",
                                &[("name", &target.name)],
                            ));
                        }
                        Err(error) => {
                            passed = false;
                            list.set_status(&trf(
                                "Could not connect to {name}: {error}",
                                &[("name", &target.name), ("error", &error)],
                            ));
                        }
                    }
                }
                list.set_enabled(true);
            }
            Some(ListAction::LogOut) => {
                account.send(ClientMessage::Logout);
                login.refresh_token = None;
                if options.test_device.is_none() {
                    login.save(AccountRole::Viewer).map_err(|e| e.to_string())?;
                }
                lines.push("logged out".into());
                break;
            }
            Some(ListAction::Connect(id)) => {
                match account.devices.iter().find(|d| d.id == id).cloned() {
                    // On a thread of its own: the list stays usable, for more sessions at once. The UI test takes this
                    // path too, as a person's click does (2026-11-27: it took a session on the list's own thread
                    // instead, so no test ever ran a session through its link, which carries the ICE restarts).
                    Some(target) if target.controllable => 'connect: {
                        let mut device_options = options.clone();
                        device_options.then = tool.or(options.then);
                        // One window per device (window_claim.rs): one open already (or still connecting) comes to
                        // the front instead.
                        let Some(claim) = crate::window_claim::claim(
                            &target.id,
                            crate::window_claim::Ask::of(device_options.then),
                            lines,
                        ) else {
                            list.set_status(&trf(
                                "{name} is already open in its own window.",
                                &[("name", &target.name)],
                            ));
                            break 'connect;
                        };
                        let saved = RelayChoice::load();
                        let direct = saved.always
                            && direct_once.take().is_some_and(|(id, at)| {
                                id == target.id && at.elapsed() < DIRECT_ONCE
                            });
                        let relay = if direct {
                            lines.push(
                                "relay choice: direct this once, at the person's click".into(),
                            );
                            RelayChoice {
                                always: false,
                                ..saved.clone()
                            }
                        } else {
                            saved.clone()
                        };
                        match start_peer(account, &target, options, Addresses::All, relay, lines) {
                            Ok((peer, started, session_id, mac_keyboard)) => {
                                list.set_status(&if direct {
                                    trf(
                                        "Connected to {name} directly, this once (“Connect via a relay server” stays on).",
                                        &[("name", &target.name)],
                                    )
                                } else {
                                    trf("Connected to {name}.", &[("name", &target.name)])
                                });
                                let (link, signal) =
                                    crate::link::pair(&target.id, &session_id, account.local_ip());
                                running.push((
                                    target.name.clone(),
                                    session_thread(
                                        &device_options,
                                        peer,
                                        started,
                                        target.clone(),
                                        mac_keyboard,
                                        signal,
                                        Some(claim),
                                    ),
                                    link,
                                ));
                            }
                            Err(error)
                                if saved.always
                                    && error.starts_with(queqiao_transport::NO_RELAY) =>
                            {
                                passed = false;
                                lines.push(format!("session failed: {error}"));
                                direct_once = Some((target.id.clone(), Instant::now()));
                                list.set_status(&trf(
                                    "No relay server can carry a session to {name} now, and “Connect via a relay server” is on. Click {name} again within a minute to connect directly this once.",
                                    &[("name", &target.name)],
                                ));
                            }
                            Err(error) => {
                                passed = false;
                                lines.push(format!("session failed: {error}"));
                                list.set_status(&trf(
                                    "Could not connect to {name}: {error}",
                                    &[("name", &target.name), ("error", &error)],
                                ));
                            }
                        }
                    }
                    Some(target) => {
                        list.set_status(&trf(
                            "{name} is offline: Queqiao is not running there.",
                            &[("name", &target.name)],
                        ));
                    }
                    None => {}
                }
            }
            None => {}
        }
        // Sessions that ended.
        let (ended, still): (Vec<Running>, Vec<Running>) = running
            .drain(..)
            .partition(|(_, thread, _)| thread.is_finished());
        running = still;
        // The sessions still open: their signaling through the account (ICE restarts).
        for (_, _, link) in &running {
            link.serve(account);
        }
        for (name, thread, _) in ended {
            let (result, session_lines) = thread
                .join()
                .unwrap_or_else(|_| (Err("the session's thread failed".into()), Vec::new()));
            lines.extend(session_lines);
            sessions += 1;
            match result {
                Ok(ok) => {
                    passed &= ok;
                    list.set_status(&trf(
                        "The session with {name} has ended.",
                        &[("name", &name)],
                    ));
                }
                Err(error) => {
                    passed = false;
                    lines.push(format!("session failed: {error}"));
                    list.set_status(&trf(
                        "Could not connect to {name}: {error}",
                        &[("name", &name), ("error", &error)],
                    ));
                }
            }
        }
        // The UI test ends with its one session.
        if options.ui_test.is_some() && test_picked && running.is_empty() && sessions > 0 {
            break;
        }
        if reconnect_at.is_none() {
            while let Some(event) = account.next_event(Duration::ZERO) {
                match event {
                    AccountEvent::Devices(devices) => {
                        list.set_rows(rows(&devices, &account.device_id, &notes))
                    }
                    AccountEvent::Closed(reason) => {
                        list.set_status(&trf(
                            "Lost the connection to the server ({reason}). Trying again...",
                            &[("reason", &reason)],
                        ));
                        reconnect_at = Some(Instant::now() + Duration::from_secs(2));
                        break;
                    }
                    AccountEvent::Error(message) | AccountEvent::Notice(message) => {
                        list.set_status(&message)
                    }
                    AccountEvent::DeviceJoined(name) => list.set_status(&trf(
                        "A new device, {name}, logged in to your account. If that was not you, change your password and take it out of the account.",
                        &[("name", &name)],
                    )),
                    AccountEvent::DeviceKeyChanged(name) => list.set_status(&trf(
                        "{name} logged in again with a new device key. If that was not you, change your password and take it out of the account.",
                        &[("name", &name)],
                    )),
                    // A running session's ICE restart message (taken here before its link saw it): handed on.
                    event @ AccountEvent::Signal { .. } => {
                        for (_, _, link) in &running {
                            if link.forward(account, &event) {
                                break;
                            }
                        }
                    }
                    AccountEvent::IceServers { .. }
                    | AccountEvent::PasswordChecked
                    | AccountEvent::PasswordChanged(_)
                    | AccountEvent::HelpOpen(_)
                    | AccountEvent::HelpClosed(_)
                    | AccountEvent::HelpRequested { .. }
                    | AccountEvent::HelpGranted(_)
                    | AccountEvent::HelpAsked { .. }
                    | AccountEvent::WakeRequest { .. }
                    | AccountEvent::EndControl(_)
                    | AccountEvent::Update { .. } => {}
                }
            }
        }
        if reconnect_at.is_some_and(|at| Instant::now() >= at) {
            match Account::connect(login, identity, AccountRole::Viewer, None) {
                Ok(new) => {
                    *account = new;
                    list.set_rows(rows(&account.devices, &account.device_id, &notes));
                    list.set_status(tr("Connected to the server again."));
                    reconnect_at = None;
                }
                Err(error) => {
                    list.set_status(&trf(
                        "The server cannot be reached ({error}). Trying again...",
                        &[("error", &error.to_string())],
                    ));
                    reconnect_at = Some(Instant::now() + Duration::from_secs(5));
                }
            }
        }
        // The UI test: select the device once it is online and press Connect, as a person would.
        if let Some(key) = &options.ui_test
            && !test_picked
        {
            let online = account
                .devices
                .iter()
                .any(|d| (d.id == *key || d.name.eq_ignore_ascii_case(key)) && d.controllable);
            if online && list.select(key) {
                settle(|| list.next(20).is_some());
                if let Some(folder) = pictures {
                    list.save_picture(&folder.join("devices.bmp"))
                        .map_err(|e| format!("device list picture: {e}"))?;
                }
                list.press_connect();
                test_picked = true;
            } else if Instant::now() > test_deadline {
                return Err(format!("{key} did not come online within 30 s"));
            }
        }
    }
    lines.push(format!("{sessions} sessions from the device list"));
    // The list was closed: sessions still open end when their windows do.
    for (name, thread, _) in running {
        let (result, session_lines) = thread
            .join()
            .unwrap_or_else(|_| (Err("the session's thread failed".into()), Vec::new()));
        lines.extend(session_lines);
        sessions += 1;
        if let Err(error) = &result {
            lines.push(format!("session with {name} failed: {error}"));
        }
        passed &= result.unwrap_or(false);
    }
    Ok(passed && (options.ui_test.is_none() || sessions == 1))
}

/// Lets a form paint for about 200 ms before its picture is taken; `step` handles messages.
fn settle(mut step: impl FnMut() -> bool) {
    for _ in 0..10 {
        let _ = step();
    }
}

/// The device list's rows: devices that can be controlled first, then by name.
/// The device list's rows: favourites first, then those that can be controlled, then by name. Phones are left out:
/// nobody controls one (the user, 2026-11-29).
fn rows(devices: &[Device], own: &str, notes: &DeviceNotes) -> Vec<DeviceRow> {
    let mut sorted: Vec<&Device> = devices.iter().filter(|d| !d.is_phone()).collect();
    sorted.sort_by_key(|d| {
        (
            !notes.get(&d.id).favourite,
            !d.controllable,
            notes.label(&d.id, &d.name).to_lowercase(),
        )
    });
    sorted
        .into_iter()
        .map(|d| DeviceRow {
            id: d.id.clone(),
            name: notes.label(&d.id, &d.name),
            status: format!(
                "{}{}",
                tr(if d.controllable { "Online" } else { "Offline" }),
                if d.id == own {
                    format!(" - {}", tr("this PC"))
                } else {
                    String::new()
                }
            ),
        })
        .collect()
}

/// Waits until the device (id or name, any case) can be controlled.
fn wait_for_device(account: &mut Account, key: &str, timeout: Duration) -> Result<Device, String> {
    let deadline = Instant::now() + timeout;
    loop {
        if account.setup_cancelled() {
            return Err("viewer window closed".into());
        }
        let found = account
            .devices
            .iter()
            .find(|d| (d.id == key || d.name.eq_ignore_ascii_case(key)) && d.controllable);
        if let Some(device) = found {
            return Ok(device.clone());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            let known: Vec<&str> = account.devices.iter().map(|d| d.name.as_str()).collect();
            return Err(format!(
                "{key} is not online (devices on the account: {})",
                known.join(", ")
            ));
        }
        if let Some(AccountEvent::Closed(reason)) =
            account.next_event(left.min(Duration::from_millis(200)))
        {
            return Err(reason);
        }
    }
}

/// The main window still has the inputs. Report once and exit without a second form
/// or the launcher's general error box. Scripts receive the original diagnosis.
fn help_refused(
    options: &Options,
    message: &str,
    lines: &mut Vec<String>,
    show: impl FnOnce(),
) -> Result<bool, String> {
    if message == "wrong help ID or code" && options.may_ask() {
        lines.push(format!("help refused: {message}"));
        show();
        return Ok(false);
    }
    if options.may_ask() {
        Err(help_request_error(message))
    } else {
        Err(message.to_owned())
    }
}

/// Translate only the account service's known replies, preserving transport errors.
fn help_request_error(message: &str) -> String {
    if let Some(minutes) = message
        .strip_prefix("too many wrong tries: try again in ")
        .and_then(|s| s.strip_suffix(" min"))
        .filter(|s| s.parse::<u32>().is_ok())
    {
        return trf(
            "Too many attempts. Try again in {minutes} minutes.",
            &[("minutes", minutes)],
        );
    }
    tr_known(message)
}

/// The "Help someone..." dialog: the help ID and code, until the server grants them (or the person gives up).
/// Filled in from an invitation link, or else from an invitation on the clipboard; Connect stays the person's click.
fn ask_for_help_target(
    account: &mut Account,
    prefill: Option<(String, String)>,
    options: &Options,
    pictures: Option<&Path>,
    lines: &mut Vec<String>,
) -> Option<Device> {
    let mut form = HelpForm::new().ok()?;
    let clipboard = || {
        queqiao_input::clipboard_text(None)
            .as_deref()
            .and_then(queqiao_core::invitation::parse)
    };
    match prefill {
        Some((help_id, code)) => {
            form.fill(&help_id, &code);
            form.set_status(tr(
                "Filled in from the invitation link: check it and press Connect.",
            ));
        }
        None => {
            if let Some((help_id, code)) = clipboard() {
                form.fill(&help_id, &code);
                form.set_status(tr(
                    "Filled in from the clipboard: check it and press Connect.",
                ));
                lines.push(format!(
                    "help: filled in from the clipboard, help ID {help_id}"
                ));
            }
        }
    }
    if options.test_submit_help {
        settle(|| form.next(20).is_some());
        if let Some(folder) = pictures {
            let _ = form.save_picture(&folder.join("help_form.bmp"));
        }
        form.press_connect();
    }
    loop {
        match form.next(50) {
            Some(HelpAction::Submit { help_id, code }) => {
                match account.request_help(&help_id, &code) {
                    Ok(target) => {
                        lines.push(format!("help granted: {} ({})", target.name, target.id));
                        return Some(target);
                    }
                    Err(error) if options.test_submit_help => {
                        lines.push(format!("help refused: {error}"));
                        return None;
                    }
                    Err(error) if error.0 == "wrong help ID or code" => {
                        form.set_status("");
                        queqiao_display::show_help_error();
                    }
                    Err(error) => form.set_status(&help_request_error(&error.0)),
                }
            }
            Some(HelpAction::Cancel) => return None,
            None => {}
        }
    }
}

/// Says hello to `target`'s agent on a new session (its id), taking control from the device that has it when the person
/// says so: one device controls a PC at a time (the user, 2026-11-26). None: the person let the other device keep it.
fn hello_to(
    account: &mut Account,
    target: &Device,
    options: &Options,
    via: ConnectVia,
    screen: Option<queqiao_core::protocol::StartupScreen>,
    lines: &mut Vec<String>,
) -> Result<Option<(String, bool, bool)>, String> {
    let mut take_over = options.take_over;
    loop {
        let id = new_session_id();
        let mut signal = account.session(&target.id, AccountRole::Agent, &id);
        let response = match via {
            ConnectVia::Help => signal.hello_for_help(),
            ConnectVia::Devices => signal.hello_with_screen("viewer", take_over, screen),
        };
        let error = match response {
            Ok(hello) => {
                return Ok(Some((
                    id,
                    hello.mac_keyboard || target.platform == "macos",
                    screen.is_some() && hello.startup_screen == screen,
                )));
            }
            Err(error) => error.0,
        };
        let Some(controller) = busy_controller(&error) else {
            return Err(if matches!(via, ConnectVia::Help) && options.may_ask() {
                help_request_error(&error)
            } else {
                error
            });
        };
        lines.push(format!(
            "{} is busy: {} controls it",
            target.name,
            if controller.is_empty() {
                "someone helping"
            } else {
                controller
            }
        ));
        // Someone of another account helping there cannot be taken over (they are named to nobody), and a test asks
        // nobody.
        if matches!(via, ConnectVia::Help)
            || take_over
            || controller.is_empty()
            || !options.may_ask()
        {
            return Err(busy_text(&target.name, controller));
        }
        if account.setup_cancelled() || !queqiao_display::confirm_take_over(controller) {
            lines.push(format!("the person let {controller} keep control"));
            return Ok(None);
        }
        lines.push(format!("the person takes control from {controller}"));
        take_over = true;
    }
}

/// Why a PC cannot be controlled now: another device has it.
fn busy_text(target: &str, controller: &str) -> String {
    if controller.is_empty() {
        trf(
            "{device} is in a session with someone helping from another account.",
            &[("device", target)],
        )
    } else {
        trf(
            "{controller} is controlling {device} now.",
            &[("controller", controller), ("device", target)],
        )
    }
}

#[derive(Clone, Copy)]
enum ConnectVia {
    Devices,
    Help,
}

#[allow(clippy::too_many_arguments)]
fn connect_to(
    account: &mut Account,
    target: &Device,
    options: &Options,
    device: &Gpu,
    context: &Context,
    via: ConnectVia,
    turn: Option<SetupTurn>,
    claim: Option<crate::window_claim::Claim>,
    #[cfg(windows)] mut opening: Option<crate::opening::Opening>,
    lines: &mut Vec<String>,
) -> Result<bool, String> {
    // This session's window is the device's one on this PC (asks of later clicks come to it).
    let _held = crate::window_claim::hold(claim);
    let addresses = match via {
        ConnectVia::Devices => Addresses::All,
        ConnectVia::Help => Addresses::RouteOnly,
    };
    #[cfg(windows)]
    let screen = opening.as_mut().and_then(|o| {
        o.identify(&target.name);
        o.requested_screen(options)
    });
    #[cfg(not(windows))]
    let screen = None;
    let mut greet = || hello_to(account, target, options, via, screen, lines);
    #[cfg(windows)]
    let Some(greeting) = crate::opening::during(&mut opening, &mut greet) else {
        return Ok(true);
    };
    #[cfg(not(windows))]
    let greeting = greet();
    let Some((id, mac_keyboard, _accepted)) = greeting? else {
        return Ok(true);
    };
    #[cfg(windows)]
    if let Some(o) = &mut opening {
        o.acknowledged(
            options.device.as_deref().unwrap_or(&target.id),
            _accepted,
            lines,
        );
    }
    // Answered: the next viewer of this PC may log in.
    drop(turn);
    let (mut id, mut mac_keyboard) = (id, mac_keyboard);
    let mut session_options = options.clone();
    loop {
        let mut signal = account.session(&target.id, AccountRole::Agent, &id);
        let (began, since) = (queqiao_account::connections::local_now(), Instant::now());
        let result = session(
            &session_options,
            device,
            context,
            &mut signal,
            RemoteDesktop {
                name: &target.name,
                mac_keyboard,
                #[cfg(windows)]
                opening: opening.take(),
            },
            addresses,
            lines,
        );
        if result.is_ok() {
            remember(&target.id, &target.name, began, since);
        }
        // The connection was lost (neither side ended it): connected again, a few times (the user, 2026-12-06:
        // "If the original controller needs to reconnect after a connection failure"). That PC takes it up at once:
        // its session there was this device's own. A device that took over ended it with a word, so this one never
        // comes back by itself. Not for tests, which end with their session.
        let Some(lost) = crate::session::take_lost() else {
            return result;
        };
        if !options.may_ask() {
            return result;
        }
        lines.push(format!(
            "the connection was lost ({}): connecting again", lost.reason
        ));
        session_options.then = lost.reopen;
        match reconnect(account, target, options, via, lines) {
            Reconnect::Again(again, keyboard) => (id, mac_keyboard) = (again, keyboard),
            Reconnect::Declined => return result,
            Reconnect::Failed => {
                queqiao_display::show_error(
                    tr("Queqiao"),
                    &trf(
                        "The connection to {name} was lost and could not be made again.",
                        &[("name", &target.name)],
                    ),
                );
                return result;
            }
        }
    }
}

/// How a lost session's reconnection went.
enum Reconnect {
    /// Answered: the new session's id.
    Again(String, bool),
    /// Another device controls it now, and the person let it keep it.
    Declined,
    /// Not answered after RECONNECT_TRIES.
    Failed,
}

/// The session asked for again after its connection was lost: up to RECONNECT_TRIES times, waiting longer each time
/// (that PC, or this one, may be back on the network, or Queqiao there started again).
fn reconnect(
    account: &mut Account,
    target: &Device,
    options: &Options,
    via: ConnectVia,
    lines: &mut Vec<String>,
) -> Reconnect {
    for tries in 1..=RECONNECT_TRIES {
        std::thread::sleep(RECONNECT_AFTER * tries);
        lines.push(format!("connecting again, {tries} of {RECONNECT_TRIES}"));
        match hello_to(account, target, options, via, None, lines) {
            Ok(Some((id, keyboard, _))) => return Reconnect::Again(id, keyboard),
            Ok(None) => return Reconnect::Declined,
            Err(error) => lines.push(format!("connecting again failed: {error}")),
        }
    }
    Reconnect::Failed
}

/// How many times a lost session is connected again, and the wait before the first (each next one waits longer).
const RECONNECT_TRIES: u32 = 5;
const RECONNECT_AFTER: Duration = Duration::from_secs(2);

/// A viewer's turn to set up a session (`setup_turn`), until it is dropped or the program ends.
pub(crate) struct SetupTurn(#[allow(dead_code)] Option<std::fs::File>);

/// How long a viewer waits for another one's setup at most.
const SETUP_WAIT: Duration = Duration::from_secs(15);

/// One viewer of this PC at a time from its login to its hello's answer. All of them log in as this device's viewer
/// and the server keeps one such connection, so a second login cuts off the first one's (the user, 2026-12-06, on a Mac:
/// Send files and Command line while a session was being set up, then error after error, "the server closed the
/// connection"). A file lock in the person's Queqiao folder, which the system lets go when the program ends; waited
/// for SETUP_WAIT at most, so that a viewer stuck at a question (the other PC's person asked) holds up no other for
/// long.
fn setup_turn(lines: &mut Vec<String>, cancelled: &dyn Fn() -> bool) -> SetupTurn {
    match queqiao_core::config_folder() {
        Ok(folder) => setup_turn_in(&folder, SETUP_WAIT, lines, cancelled),
        Err(error) => {
            lines.push(format!("setup turn: no Queqiao folder ({error})"));
            SetupTurn(None)
        }
    }
}

/// `setup_turn` with the lock in `folder`, waiting `wait` at most.
fn setup_turn_in(
    folder: &Path,
    wait: Duration,
    lines: &mut Vec<String>,
    cancelled: &dyn Fn() -> bool,
) -> SetupTurn {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join("viewer_setup.lock"));
    let file = match file {
        Ok(file) => file,
        Err(error) => {
            lines.push(format!("setup turn: no lock file ({error})"));
            return SetupTurn(None);
        }
    };
    let asked = Instant::now();
    loop {
        if cancelled() {
            return SetupTurn(None);
        }
        match file.try_lock() {
            Ok(()) => {
                if asked.elapsed() >= Duration::from_millis(100) {
                    lines.push(format!(
                        "setup turn: after another viewer of this PC, {} ms",
                        asked.elapsed().as_millis()
                    ));
                }
                return SetupTurn(Some(file));
            }
            Err(std::fs::TryLockError::WouldBlock) if asked.elapsed() < wait => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                lines.push(format!(
                    "setup turn: another viewer of this PC still setting up after {} ms: going on",
                    wait.as_millis()
                ));
                return SetupTurn(None);
            }
            Err(std::fs::TryLockError::Error(error)) => {
                lines.push(format!("setup turn: the lock failed ({error})"));
                return SetupTurn(None);
            }
        }
    }
}

/// Notes a session this PC started, once it ended (the main window lists them as "Recent connections").
fn remember(device_id: &str, device_name: &str, began: String, since: Instant) {
    queqiao_account::connections::record(&queqiao_account::connections::Connection {
        when: began,
        seconds: since.elapsed().as_secs(),
        device_id: device_id.to_string(),
        device_name: device_name.to_string(),
    });
}

/// How long a second click on a PC connects directly this once, after "Always through a relay server" found no relay.
const DIRECT_ONCE: Duration = Duration::from_secs(60);

/// Connects to `target` through the server: the hellos, offer, answer and candidates (signalling needs the account,
/// so this is on its thread). The peer and when it started.
fn start_peer(
    account: &mut Account,
    target: &Device,
    options: &Options,
    addresses: Addresses,
    relay: RelayChoice,
    lines: &mut Vec<String>,
) -> Result<(Peer, Instant, String, bool), String> {
    let Some((id, mac_keyboard, _)) =
        hello_to(account, target, options, ConnectVia::Devices, None, lines)?
    else {
        return Err(trf(
            "{device} stays with the device controlling it.",
            &[("device", &target.name)],
        ));
    };
    let mut signal = account.session(&target.id, AccountRole::Agent, &id);
    let started = Instant::now();
    // `relay`: as the control center's Network group was left (the relay switch and the relay server), or direct this
    // once at the person's click.
    let peer = Peer::start_with_relay(Role::Viewer, &mut signal, addresses, relay)
        .map_err(|e| e.to_string())?;
    Ok((peer, started, id, mac_keyboard))
}

/// A session on a thread of its own, with a graphics device of its own (several run at once): its outcome and
/// report lines when it ends.
fn session_thread(
    options: &Options,
    peer: Peer,
    started: Instant,
    target: Device,
    mac_keyboard: bool,
    mut signal: crate::link::LinkedSignal,
    claim: Option<crate::window_claim::Claim>,
) -> std::thread::JoinHandle<(Result<bool, String>, Vec<String>)> {
    let options = options.clone();
    std::thread::spawn(move || {
        // This session's window is the device's one on this PC (asks of later clicks come to it).
        let _held = crate::window_claim::hold(claim);
        let mut lines = Vec::new();
        let began = queqiao_account::connections::local_now();
        let result = platform::create_device().and_then(|(device, context, _)| {
            run_session(
                &options,
                &device,
                &context,
                peer,
                started,
                RemoteDesktop {
                    name: &target.name,
                    mac_keyboard,
                    #[cfg(windows)]
                    opening: None,
                },
                &mut signal,
                &mut lines,
            )
        });
        if result.is_ok() {
            remember(&target.id, &target.name, began, started);
        }
        (result, lines)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_submissions_stop_before_login_without_echoing_the_invitation() {
        for link in [
            "queqiao://help/123/ABCDEFGH",
            "queqiao://help/123456789/ABC",
        ] {
            let mut opts = parse(["--help-connect".into(), link.into()].into_iter()).unwrap();
            opts.report = Some("test-report".into());
            let mut log = Vec::new();
            assert_eq!(run_account(&opts, &mut log), Err("wrong help ID or code".into()));
            assert!(log.is_empty());
        }
    }

    #[test]
    fn help_refusals_are_distinct_from_connection_errors() {
        let wrong = help_request_error("wrong help ID or code");
        assert_eq!(wrong, tr("wrong help ID or code"));
        for message in [
            "the person at that PC declined",
            "no answer to the help request",
            "too many wrong tries: try again in 3 min",
        ] {
            assert_ne!(help_request_error(message), wrong);
        }
        assert_eq!(help_request_error("network unreachable"), "network unreachable");
    }

    #[test]
    fn viewers_of_one_pc_set_up_one_after_the_other() {
        let folder = std::env::temp_dir().join(format!("qq_setup_turn_{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut lines = Vec::new();
        let first = setup_turn_in(&folder, Duration::from_secs(1), &mut lines, &|| false);
        assert!(first.0.is_some(), "{lines:?}");
        // A second viewer waits its turn, and goes on without it after the wait.
        let stopped = setup_turn_in(&folder, Duration::from_secs(30), &mut lines, &|| true);
        assert!(stopped.0.is_none());
        assert!(lines.is_empty());
        let asked = Instant::now();
        let second = setup_turn_in(&folder, Duration::from_millis(300), &mut lines, &|| false);
        assert!(second.0.is_none());
        assert!(asked.elapsed() >= Duration::from_millis(300));
        assert!(
            lines.last().unwrap().contains("still setting up"),
            "{lines:?}"
        );
        // The first one answered: the next one's turn at once.
        drop(first);
        let third = setup_turn_in(&folder, Duration::from_millis(300), &mut lines, &|| false);
        assert!(third.0.is_some(), "{lines:?}");
        drop(third);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn the_device_list_leaves_phones_out() {
        let device = |id: &str, name: &str, controllable: bool, platform: &str| Device {
            id: id.into(),
            name: name.into(),
            controllable,
            online: controllable,
            public_key: "00".into(),
            controlled_by: String::new(),
            platform: platform.into(),
        };
        let devices = [
            device("pc-1", "Office PC", true, "windows"),
            device("phone-1", "Pixel", false, "android"),
            device("phone-2", "iPhone", false, "ios"),
            // HarmonyOS, of any kind (phone, tablet, PC): it only controls (the user, 2026-11-30).
            device("phone-3", "Mate", true, "harmonyos"),
            device("pc-2", "Laptop", false, "linux"),
            // From an earlier server, or not logged in since: shown, as a PC.
            device("pc-3", "Old PC", false, ""),
        ];
        let shown: Vec<String> = rows(&devices, "pc-2", &DeviceNotes::in_memory())
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(shown, ["pc-1", "pc-2", "pc-3"]);
    }
}
