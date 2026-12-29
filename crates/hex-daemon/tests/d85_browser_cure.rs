#![forbid(unsafe_code)]

#[test]
fn inv_d85_be_03_no_hot_polling() {
    for source in [
        include_str!("../../hex-browser/src/managed.rs"),
        include_str!("../../hex-browser/src/transport.rs"),
        include_str!("../../hex-browser/src/dev_proxy.rs"),
        include_str!("../../hex-browser/src/engine.rs"),
        include_str!("../../hex-browser/src/lib.rs"),
    ] {
        for ms in 1..=5 {
            assert!(!source.contains(&format!("sleep(Duration::from_millis({ms}))")));
        }
        assert!(!source.contains("2u16)") && !source.contains("const TICK:"));
    }
}

const BROWSER: &str = include_str!("../src/transport/wire/browser.rs");

#[test]
fn inv_v46_sec4_owner_replay_and_quarantine() {
    assert!(
        BROWSER.contains("reconcile_quarantine") && BROWSER.contains("driver.wait_for_cleanup()")
    );
    assert!(BROWSER.contains("Built-in browser is currently in use by another session."));
    assert!(
        BROWSER.contains("file:// URLs are blocked") && BROWSER.contains("http://127.0.0.1:<port>")
    );
    assert!(BROWSER.contains("INSERT OR IGNORE INTO browser_dispatch"));
}

#[test]
fn inv_v46_sec4b_01_through_04_delivery_and_first_navigation() {
    let raster = include_str!("../src/transport/wire/p2/visual_raster.rs");
    assert!(raster.lines().count() <= 240);
    let visual = include_str!("../src/transport/wire/p2/visual_workspace.rs");
    assert!(visual.contains("viewport_px") && visual.contains("visual_raster::compose"));
    let delivery = BROWSER
        .split("fn visual_delivery(")
        .nth(1)
        .unwrap_or_default()
        .split("fn browser_status(")
        .next()
        .unwrap_or_default();
    for token in [
        "dev_sessions",
        "slot.active",
        "browser_owner",
        "validate_frame_epoch",
    ] {
        assert!(delivery.contains(token));
    }
    assert!(BROWSER.contains("Duration::from_millis(300)"));
    let engine = include_str!("../../hex-browser/src/engine.rs");
    assert!(engine.contains("resize_epoch") && engine.contains("!events.navigating"));
}
