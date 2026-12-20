use std::cell::RefCell;
use std::path::Path;

use tempfile::TempDir;

use super::*;

fn ok(stdout: &str) -> CmdResult {
    CmdResult {
        success: true,
        stdout: stdout.to_string(),
        stderr: String::new(),
    }
}

fn err(stderr: &str) -> CmdResult {
    CmdResult {
        success: false,
        stdout: String::new(),
        stderr: stderr.to_string(),
    }
}

#[test]
fn install_writes_units_enables_timer_and_prints_next_run() {
    let tmp = TempDir::new().unwrap();
    let units_dir = tmp.path().join("systemd/user");
    let calls = RefCell::new(Vec::<Vec<String>>::new());
    let exe = Path::new("/home/dev/.cargo/bin/workmux");

    let deps = TimerDeps {
        is_linux: true,
        run_systemctl: &|args| {
            calls
                .borrow_mut()
                .push(args.iter().map(|s| (*s).to_string()).collect());
            if args.contains(&"NextElapseUSecRealtime") {
                Ok(ok(
                    "NextElapseUSecRealtime=Sat 2026-12-19 21:50:00 EST\nNextElapseUSecMonotonic=0\n",
                ))
            } else {
                Ok(ok(""))
            }
        },
        run_loginctl: &|args| {
            assert_eq!(args, ["show-user", "dev", "-p", "Linger"]);
            Ok(ok("Linger=yes\n"))
        },
        exe_path: exe,
        path_env: "/home/dev/.cargo/bin:/usr/bin:/bin",
        user: "dev",
        interval_secs: 300,
    };

    let report = install_with(&units_dir, &deps).unwrap();
    assert!(!report.already_installed);
    assert!(report.rewrote_units);
    assert_eq!(
        report.next_run.as_deref(),
        Some("Sat 2026-12-19 21:50:00 EST")
    );
    assert!(report.linger_warning.is_none());

    let service = fs::read_to_string(units_dir.join(SERVICE_UNIT)).unwrap();
    assert!(service.contains("Type=oneshot"));
    assert!(service.contains("Environment=\"PATH=/home/dev/.cargo/bin:/usr/bin:/bin\""));
    assert!(service.contains("ExecStart=/home/dev/.cargo/bin/workmux foreman watchdog"));

    let timer = fs::read_to_string(units_dir.join(TIMER_UNIT)).unwrap();
    assert!(timer.contains("OnCalendar=*:0/5"));
    assert!(timer.contains("Persistent=true"));
    assert!(timer.contains("WantedBy=timers.target"));

    let recorded = calls.borrow();
    assert!(recorded.iter().any(|c| c == &["--user", "daemon-reload"]));
    assert!(
        recorded
            .iter()
            .any(|c| c == &["--user", "enable", TIMER_UNIT])
    );
    assert!(
        recorded
            .iter()
            .any(|c| c == &["--user", "restart", TIMER_UNIT])
    );
    assert!(
        report
            .format()
            .contains("next run: Sat 2026-12-19 21:50:00 EST")
    );
}

#[test]
fn reinstall_reports_already_installed_when_unchanged_and_rewrites_when_changed() {
    let tmp = TempDir::new().unwrap();
    let units_dir = tmp.path().join("systemd/user");
    let calls = RefCell::new(Vec::<Vec<String>>::new());
    let exe = Path::new("/usr/local/bin/workmux");

    let run_systemctl = |args: &[&str]| {
        calls
            .borrow_mut()
            .push(args.iter().map(|s| (*s).to_string()).collect());
        if args.contains(&"UnitFileState") {
            Ok(ok("UnitFileState=enabled\nActiveState=active\n"))
        } else {
            Ok(ok("NextElapseUSecRealtime=Sat 2026-12-19 21:55:00 EST\n"))
        }
    };
    let run_loginctl = |_args: &[&str]| Ok(ok("Linger=yes\n"));
    let make_deps = |path_env: &'static str, interval_secs: u64| TimerDeps {
        is_linux: true,
        run_systemctl: &run_systemctl,
        run_loginctl: &run_loginctl,
        exe_path: exe,
        path_env,
        user: "dev",
        interval_secs,
    };

    let first = install_with(&units_dir, &make_deps("/usr/bin", 300)).unwrap();
    assert!(first.rewrote_units);
    calls.borrow_mut().clear();

    let second = install_with(&units_dir, &make_deps("/usr/bin", 300)).unwrap();
    assert!(second.already_installed);
    assert!(!second.rewrote_units);
    assert!(second.format().contains("already installed"));
    assert!(
        !calls
            .borrow()
            .iter()
            .any(|c| c == &["--user", "daemon-reload"])
    );
    calls.borrow_mut().clear();

    let third = install_with(&units_dir, &make_deps("/custom/bin:/usr/bin", 300)).unwrap();
    assert!(third.rewrote_units);
    assert!(!third.already_installed);
    assert!(
        calls
            .borrow()
            .iter()
            .any(|c| c == &["--user", "daemon-reload"])
    );
    assert!(
        calls
            .borrow()
            .iter()
            .any(|c| c == &["--user", "enable", "--now", TIMER_UNIT])
    );
    let service = fs::read_to_string(units_dir.join(SERVICE_UNIT)).unwrap();
    assert!(service.contains("Environment=\"PATH=/custom/bin:/usr/bin\""));
    calls.borrow_mut().clear();

    let fourth = install_with(&units_dir, &make_deps("/custom/bin:/usr/bin", 420)).unwrap();
    assert!(fourth.rewrote_units);
    assert!(!fourth.already_installed);
    assert!(
        calls
            .borrow()
            .iter()
            .any(|c| c == &["--user", "daemon-reload"])
    );
    assert!(
        calls
            .borrow()
            .iter()
            .any(|c| c == &["--user", "enable", TIMER_UNIT])
    );
    assert!(
        calls
            .borrow()
            .iter()
            .any(|c| c == &["--user", "restart", TIMER_UNIT])
    );
}

#[test]
fn install_warns_when_linger_is_disabled() {
    let tmp = TempDir::new().unwrap();
    let units_dir = tmp.path().join("systemd/user");
    let deps = TimerDeps {
        is_linux: true,
        run_systemctl: &|_| Ok(ok("")),
        run_loginctl: &|_| Ok(ok("Linger=no\n")),
        exe_path: Path::new("/usr/local/bin/workmux"),
        path_env: "/usr/bin",
        user: "alice",
        interval_secs: 300,
    };

    let report = install_with(&units_dir, &deps).unwrap();
    let warning = report.linger_warning.expect("expected linger warning");
    assert!(warning.contains("won't run after a reboot until you log in"));
    assert!(warning.contains("loginctl enable-linger alice"));
}

#[test]
fn timer_uses_calendar_for_divisors_of_60_and_monotonic_otherwise() {
    let five_min = render_timer_unit(5 * 60);
    assert!(five_min.contains("OnCalendar=*:0/5"));
    assert!(five_min.contains("Persistent=true"));

    let fifteen_min = render_timer_unit(15 * 60);
    assert!(fifteen_min.contains("OnCalendar=*:0/15"));
    assert!(fifteen_min.contains("Persistent=true"));

    let seven_min = render_timer_unit(7 * 60);
    assert!(!seven_min.contains("OnCalendar="));
    assert!(seven_min.contains("OnBootSec=7m"));
    assert!(seven_min.contains("OnUnitActiveSec=7m"));

    let ninety_sec = render_timer_unit(90);
    assert!(!ninety_sec.contains("OnCalendar="));
    assert!(ninety_sec.contains("OnBootSec=90s"));
    assert!(ninety_sec.contains("OnUnitActiveSec=90s"));

    let one_hour = render_timer_unit(3600);
    assert!(!one_hour.contains("OnCalendar="));
    assert!(one_hour.contains("OnBootSec=1h"));
    assert!(one_hour.contains("OnUnitActiveSec=1h"));
}

#[test]
fn uninstall_disables_stops_and_removes_both_units() {
    let tmp = TempDir::new().unwrap();
    let units_dir = tmp.path().join("systemd/user");
    fs::create_dir_all(&units_dir).unwrap();
    fs::write(units_dir.join(SERVICE_UNIT), "svc").unwrap();
    fs::write(units_dir.join(TIMER_UNIT), "tmr").unwrap();

    let calls = RefCell::new(Vec::<Vec<String>>::new());
    let deps = TimerDeps {
        is_linux: true,
        run_systemctl: &|args| {
            calls
                .borrow_mut()
                .push(args.iter().map(|s| (*s).to_string()).collect());
            Ok(ok(""))
        },
        run_loginctl: &|_| Ok(ok("")),
        exe_path: Path::new("/usr/local/bin/workmux"),
        path_env: "/usr/bin",
        user: "dev",
        interval_secs: 0,
    };

    uninstall_with(&units_dir, &deps).unwrap();
    assert!(!units_dir.join(SERVICE_UNIT).exists());
    assert!(!units_dir.join(TIMER_UNIT).exists());
    let recorded = calls.borrow();
    assert!(
        recorded
            .iter()
            .any(|c| c == &["--user", "disable", "--now", TIMER_UNIT])
    );
    assert!(recorded.iter().any(|c| c == &["--user", "daemon-reload"]));
}

#[test]
fn unsupported_platform_and_missing_systemd_fail_with_cron_hint() {
    let tmp = TempDir::new().unwrap();
    let units_dir = tmp.path().join("systemd/user");
    let exe = Path::new("/usr/local/bin/workmux");

    let mac_deps = TimerDeps {
        is_linux: false,
        run_systemctl: &|_| Ok(ok("")),
        run_loginctl: &|_| Ok(ok("")),
        exe_path: exe,
        path_env: "/usr/bin",
        user: "dev",
        interval_secs: 300,
    };
    let mac_err = install_with(&units_dir, &mac_deps).unwrap_err().to_string();
    assert!(mac_err.contains("not supported"));
    assert!(mac_err.contains("cron"));
    assert!(mac_err.contains("foreman watchdog"));

    let no_systemd_deps = TimerDeps {
        is_linux: true,
        run_systemctl: &|_| Ok(err("Failed to connect to bus")),
        run_loginctl: &|_| Ok(ok("")),
        exe_path: exe,
        path_env: "/usr/bin",
        user: "dev",
        interval_secs: 300,
    };
    let no_sys_err = install_with(&units_dir, &no_systemd_deps)
        .unwrap_err()
        .to_string();
    assert!(no_sys_err.contains("systemd user session is not available"));
    assert!(no_sys_err.contains("cron"));
}

#[test]
fn status_reports_installed_enabled_runs_result_and_linger() {
    let tmp = TempDir::new().unwrap();
    let units_dir = tmp.path().join("systemd/user");
    fs::create_dir_all(&units_dir).unwrap();
    fs::write(units_dir.join(SERVICE_UNIT), "svc").unwrap();
    fs::write(units_dir.join(TIMER_UNIT), "tmr").unwrap();

    let deps = TimerDeps {
        is_linux: true,
        run_systemctl: &|args| {
            if args.contains(&TIMER_UNIT) {
                Ok(ok(
                    "UnitFileState=enabled\nActiveState=active\nLastTriggerUSec=Sat 2026-12-19 21:45:00 EST\nNextElapseUSecRealtime=Sat 2026-12-19 21:50:00 EST\nNextElapseUSecMonotonic=0\n",
                ))
            } else if args.contains(&SERVICE_UNIT) {
                Ok(ok("Result=success\nExecMainStatus=0\n"))
            } else {
                Ok(ok(""))
            }
        },
        run_loginctl: &|_| Ok(ok("Linger=yes\n")),
        exe_path: Path::new("/usr/local/bin/workmux"),
        path_env: "/usr/bin",
        user: "dev",
        interval_secs: 0,
    };

    let output = status_with(&units_dir, &deps).unwrap().format();
    assert!(output.contains("installed: yes"));
    assert!(output.contains("enabled: enabled"));
    assert!(output.contains("last run: Sat 2026-12-19 21:45:00 EST"));
    assert!(output.contains("next run: Sat 2026-12-19 21:50:00 EST"));
    assert!(output.contains("last result: success"));
    assert!(output.contains("linger: yes"));
}

#[test]
fn status_handles_uninstalled_infinity_and_never_run() {
    let tmp = TempDir::new().unwrap();
    let units_dir = tmp.path().join("systemd/user");
    let deps = TimerDeps {
        is_linux: true,
        run_systemctl: &|args| {
            if args.contains(&TIMER_UNIT) {
                Ok(ok(
                    "UnitFileState=\nActiveState=inactive\nLastTriggerUSec=\nNextElapseUSecRealtime=infinity\nNextElapseUSecMonotonic=0\n",
                ))
            } else if args.contains(&SERVICE_UNIT) {
                Ok(ok("Result=success\nExecMainStatus=0\n"))
            } else {
                Ok(ok(""))
            }
        },
        run_loginctl: &|_| Ok(ok("Linger=yes\n")),
        exe_path: Path::new("/usr/local/bin/workmux"),
        path_env: "/usr/bin",
        user: "dev",
        interval_secs: 0,
    };

    let output = status_with(&units_dir, &deps).unwrap().format();
    assert!(output.contains("installed: no"));
    assert!(output.contains("enabled: not-found"));
    assert!(output.contains("last run: never"));
    assert!(output.contains("next run: none"));
    assert!(output.contains("last result: none"));
    assert!(output.contains("linger: yes"));
}

#[test]
fn escapes_spaces_and_percent_in_service_unit() {
    let service = render_service_unit(Path::new("/opt/my tools/workmux"), "/bin:/opt/100%");
    assert!(service.contains("ExecStart=\"/opt/my tools/workmux\" foreman watchdog"));
    assert!(service.contains("Environment=\"PATH=/bin:/opt/100%%\""));
}
