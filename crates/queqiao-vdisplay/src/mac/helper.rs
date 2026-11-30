//! The helper process that holds one virtual screen (macOS). The program that wants a screen (the agent, the probe)
//! starts itself again as `<program> --virtual-screen <spec>`; this process makes the CGVirtualDisplay, says
//! `ready <display> <modes>` on its output, and then only waits on its input:
//! - `modes <spec>`: new modes for the screen (`taken <n>` or `failed <why>`);
//! - the end of its input: the program closed it, or ended however it ended (a crash too), and this process ends.
//!
//! The screen goes with this process: macOS takes a process' virtual screens away when its connection to the window
//! server closes. Releasing the object alone did not (CI, macOS 15: a released screen, with no other reference to it,
//! stayed online for as long as its process lived), so the screen is never released while its process goes on.

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyObject, Sel};
use objc2::{msg_send, sel};
use objc2_core_foundation::{CGPoint, CGSize};
use objc2_foundation::{NSArray, NSString};

use super::{Classes, MonitorConfig, PRODUCT, Result, VENDOR, topology, wait_until};
use crate::spec::{Said, Spec};

/// The option that starts a program as the helper, the screen's spec after it.
pub const HELPER_OPTION: &str = "--virtual-screen";

/// Makes virtual screens in this process.
struct Maker {
    classes: Classes,
    /// Where macOS calls the termination handler.
    queue: DispatchRetained<DispatchQueue>,
}

/// One line to the program (stdout is written a line at a time; the termination handler writes from macOS' queue).
fn say(said: &Said) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", said.to_line());
    let _ = out.flush();
}

/// The helper's whole life: never returns.
pub(super) fn serve(word: &str) -> ! {
    let code = match Spec::parse(word) {
        Some(spec) => run(&MonitorConfig::from_spec(&spec)),
        None => {
            say(&Said::Failed(format!("not a virtual screen: {word}")));
            2
        }
    };
    std::process::exit(code)
}

fn run(config: &MonitorConfig) -> i32 {
    let made = autoreleasepool(|_| -> Result<(Maker, Retained<AnyObject>, u32, u32)> {
        config.check()?;
        let maker = Maker {
            classes: Classes::find()?,
            queue: DispatchQueue::new("queqiao.vdisplay", None),
        };
        let ended = Arc::new(AtomicBool::new(false));
        let display = maker.make(config, ended)?;
        let modes = maker.apply(&display, config)?;
        let id: u32 = unsafe { msg_send![&*display, displayID] };
        if id == 0 {
            return Err("macOS made the virtual screen without a display id".into());
        }
        Ok((maker, display, id, modes))
    });
    let (maker, display, id, modes) = match made {
        Ok(made) => made,
        Err(error) => {
            say(&Said::Failed(error.message()));
            return 1;
        }
    };
    if wait_until(Duration::from_secs(5), || topology::is_online(id)).is_err() {
        say(&Said::Failed(
            "macOS made the virtual screen but did not bring it online".into(),
        ));
        return 1;
    }
    say(&Said::Ready { display: id, modes });
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let Some(word) = line.strip_prefix("modes ") else {
            continue;
        };
        let answer = match Spec::parse(word) {
            Some(spec) => {
                autoreleasepool(|_| maker.apply(&display, &MonitorConfig::from_spec(&spec)))
            }
            None => Err(format!("not a virtual screen: {word}").into()),
        };
        say(&match answer {
            Ok(modes) => Said::Taken { modes },
            Err(error) => Said::Failed(error.message()),
        });
    }
    // The program is done with the screen (or gone): this process ends, and the screen with it.
    0
}

impl Maker {
    fn make(&self, config: &MonitorConfig, ended: Arc<AtomicBool>) -> Result<Retained<AnyObject>> {
        let descriptor = self.descriptor(config, ended)?;
        let allocated: Allocated<AnyObject> = unsafe { msg_send![self.classes.display, alloc] };
        let display: Option<Retained<AnyObject>> =
            unsafe { msg_send![allocated, initWithDescriptor: &*descriptor] };
        Ok(display.ok_or("macOS did not make the virtual screen")?)
    }

    /// The descriptor: name, numbers, largest size, physical size, colours, queue and termination handler.
    fn descriptor(
        &self,
        config: &MonitorConfig,
        ended: Arc<AtomicBool>,
    ) -> Result<Retained<AnyObject>> {
        let descriptor: Option<Retained<AnyObject>> =
            unsafe { msg_send![self.classes.descriptor, new] };
        let descriptor = descriptor.ok_or("macOS did not make a virtual screen descriptor")?;
        let name = NSString::from_str(&format!("Queqiao {}", config.monitor_id));
        let (max_wide, max_high) = config.max_pixels();
        let (width_mm, height_mm) = config.size_mm();
        let size = CGSize::new(f64::from(width_mm), f64::from(height_mm));
        // Called when macOS ends the screen itself (not when this process goes): the program is told.
        let handler = RcBlock::new(move |_display: *mut AnyObject, _reason: *mut AnyObject| {
            if !ended.swap(true, Ordering::SeqCst) {
                say(&Said::Ended);
            }
        });
        unsafe {
            let _: () = msg_send![&*descriptor, setName: &*name];
            let _: () = msg_send![&*descriptor, setVendorID: VENDOR];
            let _: () = msg_send![&*descriptor, setProductID: PRODUCT + config.monitor_id];
            let _: () = msg_send![&*descriptor, setSerialNum: config.monitor_id];
            let _: () = msg_send![&*descriptor, setMaxPixelsWide: max_wide];
            let _: () = msg_send![&*descriptor, setMaxPixelsHigh: max_high];
            let _: () = msg_send![&*descriptor, setSizeInMillimeters: size];
            let _: () = msg_send![&*descriptor, setQueue: &*self.queue];
            let _: () = msg_send![&*descriptor, setTerminationHandler: &*handler];
        }
        // The colours of sRGB (its primaries and D65 white), where this macOS takes them: without them the screen's
        // colour profile would be undefined.
        let takes = |selector: Sel| self.classes.descriptor.responds_to(selector);
        unsafe {
            if takes(sel!(setRedPrimary:)) {
                let _: () = msg_send![&*descriptor, setRedPrimary: CGPoint::new(0.64, 0.33)];
            }
            if takes(sel!(setGreenPrimary:)) {
                let _: () = msg_send![&*descriptor, setGreenPrimary: CGPoint::new(0.30, 0.60)];
            }
            if takes(sel!(setBluePrimary:)) {
                let _: () = msg_send![&*descriptor, setBluePrimary: CGPoint::new(0.15, 0.06)];
            }
            if takes(sel!(setWhitePoint:)) {
                let _: () = msg_send![&*descriptor, setWhitePoint: CGPoint::new(0.3127, 0.3290)];
            }
        }
        Ok(descriptor)
    }

    /// The modes and HiDPI given to the screen; how many modes.
    fn apply(&self, display: &AnyObject, config: &MonitorConfig) -> Result<u32> {
        let settings: Option<Retained<AnyObject>> =
            unsafe { msg_send![self.classes.settings, new] };
        let settings = settings.ok_or("macOS did not make virtual screen settings")?;
        let modes: Vec<Retained<AnyObject>> = config
            .modes()
            .iter()
            .filter_map(|mode| {
                let allocated: Allocated<AnyObject> =
                    unsafe { msg_send![self.classes.mode, alloc] };
                let made: Option<Retained<AnyObject>> = unsafe {
                    msg_send![
                        allocated,
                        initWithWidth: mode.width,
                        height: mode.height,
                        refreshRate: f64::from(mode.refresh_hz)
                    ]
                };
                made
            })
            .collect();
        if modes.is_empty() {
            return Err("macOS took none of the virtual screen's modes".into());
        }
        let list = NSArray::from_retained_slice(&modes);
        let applied: bool = unsafe {
            let _: () = msg_send![&*settings, setHiDPI: u32::from(config.hidpi)];
            let _: () = msg_send![&*settings, setModes: &*list];
            msg_send![display, applySettings: &*settings]
        };
        if !applied {
            return Err("macOS did not take the virtual screen's modes".into());
        }
        Ok(modes.len() as u32)
    }
}
