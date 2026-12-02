//! "Keep working with the lid closed" (the user, 2026-12-02: a laptop could not be controlled with its lid closed): on
//! a laptop whose person keeps the setting on (it is on by default), closing the lid does nothing while the laptop is
//! on its power adapter, so it keeps running for the account's devices. On the battery Windows' own action stays (a
//! laptop closed into a bag still sleeps). The value Windows had is kept in `ProgramData\Queqiao` and set back when the
//! setting goes off and when the service is uninstalled. With no screen left (the lid closed and no monitor plugged in),
//! the agent shows the viewer a virtual one (its session.rs).
//!
//! The setting is the active power plan's "Lid close action" (Power Options, "Choose what closing the lid does";
//! `powercfg /q SCHEME_CURRENT SUB_BUTTONS LIDACTION`): 0 does nothing, 1 sleeps, 2 hibernates, 3 shuts down.

use std::path::PathBuf;

use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree, WIN32_ERROR};
use windows::Win32::System::Power::{
    PowerGetActiveScheme, PowerReadACValueIndex, PowerSetActiveScheme, PowerWriteACValueIndex,
};
use windows::Win32::System::SystemServices::{GUID_LIDCLOSE_ACTION, GUID_SYSTEM_BUTTON_SUBGROUP};
use windows::core::GUID;

/// Closing the lid does nothing.
const DO_NOTHING: u32 = 0;

/// Where the plan and the value Windows had are kept ("{plan as 32 hex digits} {value}") while the service has
/// changed it: in `ProgramData\Queqiao`, which only SYSTEM and administrators may change.
fn kept_path() -> PathBuf {
    crate::log::folder().join("lid-action.txt")
}

fn checked(what: &str, error: WIN32_ERROR) -> Result<(), String> {
    if error == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!(
            "{what}: {}",
            windows::core::Error::from(error.to_hresult()).message()
        ))
    }
}

fn active_plan() -> Result<GUID, String> {
    let mut plan: *mut GUID = std::ptr::null_mut();
    checked("PowerGetActiveScheme", unsafe {
        PowerGetActiveScheme(None, &mut plan)
    })?;
    if plan.is_null() {
        return Err("PowerGetActiveScheme gave no plan".into());
    }
    let guid = unsafe { *plan };
    unsafe { LocalFree(Some(HLOCAL(plan.cast()))) };
    Ok(guid)
}

/// The plan's lid action on the power adapter.
fn read(plan: &GUID) -> Result<u32, String> {
    let mut value = 0u32;
    checked("PowerReadACValueIndex", unsafe {
        PowerReadACValueIndex(
            None,
            Some(plan),
            Some(&GUID_SYSTEM_BUTTON_SUBGROUP),
            Some(&GUID_LIDCLOSE_ACTION),
            &mut value,
        )
    })?;
    Ok(value)
}

/// The plan's lid action on the power adapter set to `value`, applied at once when it is the active plan.
fn write(plan: &GUID, value: u32) -> Result<(), String> {
    checked("PowerWriteACValueIndex", unsafe {
        PowerWriteACValueIndex(
            None,
            plan,
            Some(&GUID_SYSTEM_BUTTON_SUBGROUP),
            Some(&GUID_LIDCLOSE_ACTION),
            value,
        )
    })?;
    if active_plan().is_ok_and(|active| active == *plan) {
        checked("PowerSetActiveScheme", unsafe {
            PowerSetActiveScheme(None, Some(plan))
        })?;
    }
    Ok(())
}

fn kept() -> Option<(GUID, u32)> {
    let text = std::fs::read_to_string(kept_path()).ok()?;
    let (plan, value) = text.trim().split_once(' ')?;
    Some((
        GUID::from_u128(u128::from_str_radix(plan, 16).ok()?),
        value.parse().ok()?,
    ))
}

fn keep(plan: &GUID, value: u32) -> Result<(), String> {
    std::fs::write(kept_path(), format!("{:032x} {value}", plan.to_u128()))
        .map_err(|e| format!("{}: {e}", kept_path().display()))
}

/// The lid action set to do nothing on the power adapter, in the active plan; the value it had kept first (a plan
/// changed since the last time gets its own value back).
pub fn keep_working() -> Result<String, String> {
    let plan = active_plan()?;
    if let Some((kept_plan, value)) = kept() {
        if kept_plan == plan {
            write(&plan, DO_NOTHING)?;
            return Ok("closing the lid does nothing on the power adapter".into());
        }
        // Another power plan is active now: the earlier one gets its own value back.
        write(&kept_plan, value)?;
        let _ = std::fs::remove_file(kept_path());
    }
    let value = read(&plan)?;
    if value == DO_NOTHING {
        return Ok("closing the lid did nothing on the power adapter already".into());
    }
    keep(&plan, value)?;
    write(&plan, DO_NOTHING)?;
    Ok(format!(
        "closing the lid does nothing on the power adapter (it was {value}; kept to be set back)"
    ))
}

/// Windows' own lid action back, if the service had changed it.
pub fn restore() -> Result<String, String> {
    let Some((plan, value)) = kept() else {
        return Ok("not changed by Queqiao".into());
    };
    write(&plan, value)?;
    let _ = std::fs::remove_file(kept_path());
    Ok(format!("set back to {value} on the power adapter"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kept_plan_reads_back() {
        let plan = GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);
        let text = format!("{:032x} {}", plan.to_u128(), 1);
        let (hex, value) = text.split_once(' ').unwrap();
        assert_eq!(
            GUID::from_u128(u128::from_str_radix(hex, 16).unwrap()),
            plan
        );
        assert_eq!(value, "1");
    }
}
