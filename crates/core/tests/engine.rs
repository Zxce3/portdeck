use portdeck_core::backend::Op;
use portdeck_core::engine::{Engine, REVERT_MS};
use portdeck_core::mock::{demo, MockBackend};
use portdeck_core::model::*;
use portdeck_core::store::Store;

const KEYBOARD: &str = "mock/hs/1";
const MOUSE: &str = "mock/hs/2";
const STICK: &str = "mock/hs/3";
const PHONE: &str = "mock/hs/4";
const EMPTY: &str = "mock/hs/5";
const WEBCAM: &str = "mock/hs/6";
const ME: u32 = 1000;

fn engine() -> (Engine, MockBackend) {
    let mock = demo();
    (Engine::new(Box::new(mock.clone()), Store::default()).unwrap(), mock)
}

fn device(e: &Engine, port: &str) -> Option<Device> {
    e.snapshot(0).hardware.port(port).unwrap().device.clone()
}

fn state(e: &Engine, port: &str, action: Action) -> ActionState {
    e.snapshot(0).status[port].actions.iter().find(|a| a.action == action).unwrap().clone()
}

fn device_rule(product_id: &str, serial: &str) -> Matcher {
    Matcher::Device {
        vendor_id: "0781".into(),
        product_id: product_id.into(),
        serial: serial.into(),
    }
}

/// Remove the built-in keyboard and pointer from the mock.
fn desktop(mock: &MockBackend) {
    mock.0.lock().unwrap().hw.inputs.retain(|i| !i.builtin);
}

#[test]
fn disable_reverts_unless_confirmed() {
    let (mut e, _) = engine();
    let id = e.perform(STICK, Action::Disable, None, ME, 0).unwrap().unwrap();
    assert!(e.snapshot(0).hardware.port(STICK).unwrap().disabled);
    assert_eq!(e.snapshot(1_000).pending[0].seconds_left, 14);
    assert!(!e.tick(REVERT_MS - 1));
    assert!(e.tick(REVERT_MS));
    assert!(device(&e, STICK).is_some());
    assert_eq!(e.history().last().unwrap().kind, EventKind::Connected);
    assert!(e.confirm(id, ME, REVERT_MS).is_err());
}

#[test]
fn confirmed_action_stays_and_restore_undoes_it() {
    let (mut e, _) = engine();
    let id = e.perform(STICK, Action::Disable, None, ME, 0).unwrap().unwrap();
    assert!(e.confirm(id, ME + 1, 1).is_err(), "another user");
    e.confirm(id, ME, 1).unwrap();
    e.tick(10 * REVERT_MS);
    assert!(e.snapshot(0).hardware.port(STICK).unwrap().disabled);
    e.restore();
    assert!(device(&e, STICK).is_some());
}

#[test]
fn late_confirm_reverts() {
    let (mut e, _) = engine();
    let id = e.perform(WEBCAM, Action::Deauthorize, None, ME, 0).unwrap().unwrap();
    assert!(e.confirm(id, ME, REVERT_MS).is_err());
    assert!(device(&e, WEBCAM).unwrap().authorized);
}

#[test]
fn power_controls_need_hub_support() {
    let (mut e, mock) = engine();
    for a in [Action::PowerOff, Action::PowerOn, Action::PowerCycle] {
        assert!(state(&e, STICK, a).reason.unwrap().starts_with("unsupported"));
        assert!(e.perform(STICK, a, None, ME, 0).is_err());
    }
    assert!(mock.0.lock().unwrap().ops.is_empty());

    mock.0.lock().unwrap().hw.ports[2].power_switching = true;
    assert_eq!(e.perform(STICK, Action::PowerCycle, None, ME, 0).unwrap(), None);
    assert!(device(&e, STICK).is_none());
    assert!(e.perform(STICK, Action::Enable, None, ME, 1).is_err(), "cycle in progress");
    e.tick(2_000);
    assert!(device(&e, STICK).is_some());
}

#[test]
fn internal_and_last_input_devices_are_locked() {
    let (mut e, mock) = engine();
    // With a built-in keyboard the USB one may be disabled.
    assert!(state(&e, KEYBOARD, Action::Disable).available);
    desktop(&mock);
    e.refresh().unwrap();
    for (port, what) in [(KEYBOARD, "last working keyboard"), (MOUSE, "last working pointer")] {
        for a in [
            Action::Disable,
            Action::Deauthorize,
            Action::Reset,
            Action::Unbind,
            Action::AutosuspendAllow,
        ] {
            let err = e.perform(port, a, None, ME, 0).unwrap_err();
            assert!(err.contains(what), "{port} {a:?}: {err}");
        }
    }
    assert!(mock.0.lock().unwrap().ops.is_empty());

    // The webcam port is hardwired; give it a keyboard.
    mock.0.lock().unwrap().hw.inputs.push(Input {
        name: "internal".into(),
        keyboard: true,
        usb: Some("1-6".into()),
        ..Input::default()
    });
    e.refresh().unwrap();
    assert!(e.perform(WEBCAM, Action::Disable, None, ME, 0).unwrap_err().contains("internal"));
}

#[test]
fn a_mouse_with_keys_is_not_a_spare_keyboard() {
    let (mut e, mock) = engine();
    desktop(&mock);
    mock.0.lock().unwrap().hw.inputs.push(Input {
        name: "mouse macro keys".into(),
        keyboard: true,
        usb: Some("1-2".into()),
        ..Input::default()
    });
    e.refresh().unwrap();
    assert!(e.snapshot(0).status[KEYBOARD].lock.is_some());
}

#[test]
fn a_new_keyboard_is_not_blocked_when_it_is_the_only_one() {
    let (mut e, mock) = engine();
    desktop(&mock);
    mock.0.lock().unwrap().unplug(KEYBOARD);
    e.refresh().unwrap();
    e.set_block_unknown(true).unwrap();
    // Replugged before the kernel has created its input node.
    {
        let mut s = mock.0.lock().unwrap();
        s.replug(KEYBOARD);
        s.hw.inputs.retain(|i| i.usb.as_deref() != Some("1-1"));
        s.hw.ports[0].device.as_mut().unwrap().serial = "other".into();
    }
    e.refresh().unwrap();
    assert!(device(&e, KEYBOARD).unwrap().authorized);
}

#[test]
fn an_unconfirmed_rule_does_not_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store(Some(dir.path().into()));
    let mock = demo();
    let mut e = Engine::new(Box::new(mock.clone()), store.clone()).unwrap();
    e.add_rule(false, Matcher::Port { port: WEBCAM.into() }, ME, 0).unwrap().unwrap();
    drop(e);
    let e = Engine::new(Box::new(mock), store).unwrap();
    assert!(e.snapshot(0).rules.is_empty());
    assert!(device(&e, WEBCAM).unwrap().authorized);
}

#[test]
fn system_disk_is_locked() {
    let (mut e, mock) = engine();
    mock.0.lock().unwrap().hw.system_disks = vec!["1-3".into()];
    for a in [Action::Disable, Action::Deauthorize, Action::Eject] {
        assert!(e.perform(STICK, a, None, ME, 0).unwrap_err().contains("system disk"));
    }
    e.add_rule(false, device_rule("5567", ""), ME, 0).unwrap();
    assert!(device(&e, STICK).unwrap().authorized);
    assert!(mock.0.lock().unwrap().ops.is_empty());
}

#[test]
fn eject_unmounts_before_removing() {
    let (mut e, mock) = engine();
    e.perform(STICK, Action::Eject, None, ME, 0).unwrap();
    assert_eq!(
        mock.0.lock().unwrap().ops,
        [Op::Unmount { mountpoint: "/media/stick".into() }, Op::Remove { device: "1-3".into() }]
    );
}

#[test]
fn failed_unmount_keeps_the_device() {
    let (mut e, mock) = engine();
    mock.0.lock().unwrap().fail = Some(Op::Unmount { mountpoint: "/media/stick".into() });
    assert!(e.perform(STICK, Action::Eject, None, ME, 0).is_err());
    assert!(device(&e, STICK).is_some());
}

#[test]
fn unbind_reverts_and_bind_works() {
    let (mut e, _) = engine();
    e.perform(WEBCAM, Action::Unbind, Some(0), ME, 0).unwrap().unwrap();
    assert!(device(&e, WEBCAM).unwrap().interfaces[0].driver.is_none());
    e.tick(REVERT_MS);
    assert!(device(&e, WEBCAM).unwrap().interfaces[0].driver.is_some());
    assert!(e.perform(WEBCAM, Action::Unbind, Some(7), ME, 0).is_err());
    assert!(e.perform(WEBCAM, Action::Reset, Some(0), ME, 0).is_err());
}

#[test]
fn autosuspend_is_restored_to_the_original() {
    let (mut e, _) = engine();
    e.perform(WEBCAM, Action::AutosuspendAllow, None, ME, 0).unwrap();
    e.perform(WEBCAM, Action::AutosuspendBlock, None, ME, 0).unwrap();
    e.perform(WEBCAM, Action::AutosuspendAllow, None, ME, 0).unwrap();
    e.restore();
    assert_eq!(device(&e, WEBCAM).unwrap().autosuspend, "on");
}

#[test]
fn risky_actions_warn_about_the_network() {
    let (e, _) = engine();
    assert!(state(&e, PHONE, Action::Disable).warning.unwrap().contains("internet"));
    assert!(state(&e, STICK, Action::Disable).warning.is_none());
}

#[test]
fn rules_apply_on_replug_and_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store(Some(dir.path().into()));
    let mock = demo();
    let mut e = Engine::new(Box::new(mock.clone()), store.clone()).unwrap();
    e.set_name(STICK, "Left side").unwrap();
    let id = e.add_rule(false, device_rule("5567", "SN3"), ME, 0).unwrap().unwrap();
    e.confirm(id, ME, 1).unwrap();
    assert!(!device(&e, STICK).unwrap().authorized);
    assert_eq!(state(&e, STICK, Action::Authorize).reason.unwrap(), "blocked by a rule");

    mock.0.lock().unwrap().unplug(STICK);
    e.refresh().unwrap();
    mock.0.lock().unwrap().replug(STICK);
    e.refresh().unwrap();
    assert!(!device(&e, STICK).unwrap().authorized);

    // Stopping restores the device; starting again blocks it.
    e.restore();
    assert!(device(&e, STICK).unwrap().authorized);
    drop(e);
    let mut e = Engine::new(Box::new(mock), store).unwrap();
    assert!(!device(&e, STICK).unwrap().authorized);
    assert_eq!(e.snapshot(0).status[STICK].name.as_deref(), Some("Left side"));
    assert!(e.history().iter().any(|ev| ev.kind == EventKind::Blocked));

    e.remove_rule(e.snapshot(0).rules[0].id).unwrap();
    assert!(device(&e, STICK).unwrap().authorized);
}

#[test]
fn unconfirmed_block_rule_is_removed() {
    let (mut e, _) = engine();
    e.add_rule(false, Matcher::Port { port: WEBCAM.into() }, ME, 0).unwrap().unwrap();
    e.tick(REVERT_MS);
    assert!(e.snapshot(0).rules.is_empty());
    assert!(device(&e, WEBCAM).unwrap().authorized);
}

#[test]
fn block_unknown_allows_attached_and_blocks_new() {
    let (mut e, mock) = engine();
    mock.0.lock().unwrap().unplug(STICK);
    e.refresh().unwrap();
    e.set_block_unknown(true).unwrap();
    assert!(device(&e, WEBCAM).unwrap().authorized);
    mock.0.lock().unwrap().replug(STICK);
    e.refresh().unwrap();
    assert!(!device(&e, STICK).unwrap().authorized);
    // A device allow rule beats a port block rule.
    e.add_rule(true, device_rule("5567", ""), ME, 0).unwrap();
    e.add_rule(false, Matcher::Port { port: STICK.into() }, ME, 0).unwrap();
    assert!(device(&e, STICK).unwrap().authorized);
}

#[test]
fn recover_reenables_everything_and_pauses_rules() {
    let (mut e, mock) = engine();
    e.perform(STICK, Action::Disable, None, ME, 0).unwrap();
    e.add_rule(false, Matcher::Port { port: WEBCAM.into() }, ME, 0).unwrap();
    // A change PortDeck did not make.
    mock.0.lock().unwrap().hw.ports[3].device.as_mut().unwrap().authorized = false;
    e.recover().unwrap();
    for port in [STICK, WEBCAM, PHONE] {
        assert!(device(&e, port).unwrap().authorized, "{port}");
    }
    assert!(e.snapshot(0).paused && e.snapshot(0).pending.is_empty());
    assert!(e.history().iter().any(|ev| ev.kind == EventKind::Connected && ev.port == STICK));
    e.resume().unwrap();
    assert!(!device(&e, WEBCAM).unwrap().authorized);
}

#[test]
fn rejects_bad_input() {
    let (mut e, _) = engine();
    assert!(e.perform("../../etc", Action::Disable, None, ME, 0).is_err());
    assert!(e.set_name("nope", "x").is_err());
    assert!(e.set_name(STICK, "a\nb").is_err());
    assert!(e.set_name(STICK, &"x".repeat(65)).is_err());
    assert!(e.add_rule(false, device_rule("zz", ""), ME, 0).is_err());
    assert!(e.add_rule(false, Matcher::Port { port: "x".into() }, ME, 0).is_err());
    assert!(e.perform(EMPTY, Action::Reset, None, ME, 0).is_err());
    assert_eq!(Action::parse("power_cycle"), Some(Action::PowerCycle));
    assert_eq!(Action::parse("rm -rf"), None);
}

#[test]
fn failed_write_leaves_no_pending_change() {
    let (mut e, mock) = engine();
    mock.0.lock().unwrap().fail = Some(Op::Authorize { device: "1-6".into(), authorize: false });
    assert!(e.perform(WEBCAM, Action::Deauthorize, None, ME, 0).is_err());
    assert!(e.snapshot(0).pending.is_empty());
}
