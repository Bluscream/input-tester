use super::*;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|a| (*a).to_owned()).collect()
}

fn launch(list: &[&str]) -> Option<Launch> {
    match parse(&args(list)) {
        Cli::Run(l) => Some(l),
        _ => None,
    }
}

fn mode(list: &[&str]) -> Option<Mode> {
    launch(list).map(|l| l.mode)
}

fn fails(list: &[&str]) -> bool {
    matches!(parse(&args(list)), Cli::Fail(t) if t.starts_with("error:"))
}

/// Whether `list` parses to `KeySweeper` started like this.
fn sweeps(list: &[&str], field: Option<Field>, seed: Option<u64>, paused: bool) -> bool {
    mode(list)
        == Some(Mode::KeySweeper(GameStart {
            field,
            seed,
            paused,
        }))
}

#[test]
fn no_arguments_is_a_plain_start() {
    assert_eq!(launch(&[]), Some(Launch::default()));
}

#[test]
fn help_and_version() {
    assert_eq!(
        parse(&args(&["--version"])),
        Cli::Print(format!("input-tester {}\n", env!("CARGO_PKG_VERSION")))
    );
    assert_eq!(parse(&args(&["-V"])), parse(&args(&["--version"])));
    assert!(matches!(parse(&args(&["-h"])), Cli::Print(_)));
}

#[test]
fn help_lists_every_option_and_field() {
    let Cli::Print(help) = parse(&args(&["--help"])) else {
        panic!("--help prints");
    };
    for word in [
        "Usage: input-tester",
        "--keysweeper",
        "--field",
        "--seed",
        "--paused",
        "--test",
        "--stop",
        "--quit",
        "--device",
        "--config-dir",
        "--no-openrgb",
        "--minimized",
        "--log-level",
        "letters",
        "numpad",
        "full",
    ] {
        assert!(help.contains(word), "{word} missing from:\n{help}");
    }
}

#[test]
fn help_with_other_switches_still_only_prints() {
    // Printing never starts the app, so it never reaches an open instance either.
    for list in [
        &["--keysweeper", "--help"][..],
        &["--version", "--keysweeper"],
        &["--test", "--help"],
        &["--quit", "--version"],
    ] {
        assert!(matches!(parse(&args(list)), Cli::Print(_)), "{list:?}");
    }
}

#[test]
fn keysweeper_and_fields() {
    assert!(sweeps(&["--keysweeper"], None, None, false));
    assert!(sweeps(&["--keysweeper", "--keysweeper"], None, None, false));
    for (value, field) in [
        ("letters", Field::Main),
        ("main", Field::Main),
        ("numpad", Field::Numpad),
        ("full", Field::Full),
        ("NumPad", Field::Numpad),
    ] {
        let f = Some(field);
        assert!(
            sweeps(&["--field", value], f, None, false),
            "--field {value}"
        );
        assert!(sweeps(&[&format!("--field={value}")], f, None, false));
        assert!(sweeps(&["--keysweeper", "--field", value], f, None, false));
    }
    assert!(
        sweeps(
            &["--field", "numpad", "--field", "full"],
            Some(Field::Full),
            None,
            false
        ),
        "the last one wins"
    );
}

#[test]
fn seed_and_paused() {
    assert!(sweeps(&["--seed", "42"], None, Some(42), false));
    assert!(sweeps(
        &["--field", "full", "--seed", "7", "--paused"],
        Some(Field::Full),
        Some(7),
        true
    ));
    assert!(fails(&["--paused"]), "the offered fields cannot pause");
    assert!(fails(&["--keysweeper", "--paused"]));
    for bad in ["-1", "x", "18446744073709551616"] {
        assert!(fails(&["--seed", bad]), "--seed {bad}");
    }
}

#[test]
fn bad_field_values_fail() {
    for list in [
        &["--field"][..],
        &["--field", "arrows"],
        &["--field="],
        &["--field", "letters,numpad"],
    ] {
        assert!(fails(list), "{list:?}");
    }
}

#[test]
fn test_stop_and_quit_exclude_the_game_and_each_other() {
    assert_eq!(mode(&["--test"]), Some(Mode::Test));
    assert_eq!(mode(&["--stop"]), Some(Mode::Stop));
    assert_eq!(mode(&["--quit"]), Some(Mode::Quit));
    for list in [
        &["--test", "--keysweeper"][..],
        &["--field", "full", "--test"],
        &["--seed", "1", "--test"],
        &["--stop", "--test"],
        &["--stop", "--keysweeper"],
        &["--quit", "--stop"],
        &["--quit", "--field", "full"],
    ] {
        assert!(fails(list), "{list:?}");
    }
}

#[test]
fn only_stop_and_quit_need_a_running_window() {
    assert!(Mode::Stop.needs_running() && Mode::Quit.needs_running());
    for m in [
        Mode::Normal,
        Mode::Test,
        Mode::KeySweeper(GameStart::default()),
    ] {
        assert!(!m.needs_running(), "{m:?}");
    }
}

#[test]
fn which_second_starts_take_focus() {
    for list in [&[][..], &["--keysweeper"], &["--test"], &["--device", "x"]] {
        assert!(launch(list).is_some_and(|l| l.takes_focus()), "{list:?}");
    }
    for list in [
        &["--stop"][..],
        &["--quit"],
        &["--minimized"],
        &["--test", "--minimized"],
    ] {
        assert!(launch(list).is_some_and(|l| !l.takes_focus()), "{list:?}");
    }
}

#[test]
fn device_and_startup_options() {
    let Some(l) = launch(&[
        "--device",
        "usb:320f:505b",
        "--config-dir",
        "portable/cfg",
        "--no-openrgb",
        "--minimized",
        "--log-level",
        "input_tester=debug,info",
        "--test",
    ]) else {
        panic!("a valid command line");
    };
    assert_eq!(l.mode, Mode::Test);
    assert_eq!(l.device.as_deref(), Some("usb:320f:505b"));
    assert_eq!(
        l.startup,
        Startup {
            config_dir: Some(PathBuf::from("portable/cfg")),
            no_openrgb: true,
            minimized: true,
            log_level: Some("input_tester=debug,info".to_owned()),
        }
    );
}

#[test]
fn options_with_values_need_one() {
    for list in [&["--device"][..], &["--config-dir"], &["--log-level"]] {
        assert!(fails(list), "{list:?}");
    }
}

#[test]
fn empty_values_fail() {
    // `--config-dir "$UNSET"` must not end in a panic while the window opens.
    for list in [["--config-dir", ""], ["--device", ""], ["--device", " "]] {
        assert!(fails(&list), "{list:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_folder_name_need_not_be_unicode() {
    use std::os::unix::ffi::OsStringExt;
    let dir = OsString::from_vec(b"/tmp/caf\xe9".to_vec());
    let Cli::Run(l) = parse(&[OsString::from("--config-dir"), dir.clone()]) else {
        panic!("a valid command line");
    };
    assert_eq!(l.startup.config_dir, Some(PathBuf::from(dir)));
}

#[test]
fn a_device_id_is_trimmed() {
    let id = launch(&["--device", " usb:320f:505b "]).and_then(|l| l.device);
    assert_eq!(id.as_deref(), Some("usb:320f:505b"));
}

/// C1 of the round-12 audit.
#[test]
fn a_mistyped_log_level_fails() {
    for bad in [
        "wran",
        "warning",
        "information",
        "verbose",
        "none",
        "",
        " ",
        "info,",
        ",info",
        "info warn",
        "debug;x",
        "a=b=c",
        "=",
        "=info",
        "input_tester=",
        "input_tester=wran",
        "3",
        "input_tester=3",
        "x[",
        "input_tester",
    ] {
        assert!(fails(&["--log-level", bad]), "{bad:?}");
    }
    let Cli::Fail(text) = parse(&args(&["--log-level", "wran"])) else {
        panic!("refused");
    };
    assert!(text.contains("\"wran\" is neither a level"), "{text}");
    for good in [
        "off",
        "error",
        "warn",
        "INFO",
        "debug",
        "trace",
        "input_tester=debug,info",
        "warn,input_tester::lighting=trace",
        "input_tester[span{a=1}]=debug,warn",
    ] {
        assert!(!fails(&["--log-level", good]), "{good:?}");
    }
}

#[test]
fn a_bad_log_filter_fails() {
    assert!(fails(&["--log-level", "input_tester=loud"]));
    assert_eq!(
        launch(&["--log-level", "trace"]).and_then(|l| l.startup.log_level),
        Some("trace".to_owned())
    );
}

#[test]
fn option_names_are_case_sensitive_and_need_two_dashes() {
    for list in [
        &["--KeySweeper"][..],
        &["--TEST"],
        &["--Field", "full"],
        &["-keysweeper"],
        &["-test"],
        &["-quit"],
    ] {
        assert!(fails(list), "{list:?}");
    }
}

#[test]
fn unknown_arguments_fail() {
    for list in [
        &["--verbose"][..],
        &["keysweeper"],
        &["---keysweeper"],
        &["--keysweeper=1"],
        &["--test=yes"],
        &["-k"],
        &["-v"],
    ] {
        assert!(fails(list), "{list:?}");
    }
    assert!(matches!(parse(&args(&["--verbose"])), Cli::Fail(t) if t.contains("--verbose")));
}

#[test]
fn second_start_hands_over_the_command_line() {
    let exe = r"C:\x\input-tester.exe";
    assert_eq!(
        second_start(&args(&[exe, "--field", "numpad", "--seed", "3"])).mode,
        Mode::KeySweeper(GameStart {
            field: Some(Field::Numpad),
            seed: Some(3),
            paused: false,
        })
    );
    assert_eq!(second_start(&args(&[exe, "--test"])).mode, Mode::Test);
    assert_eq!(second_start(&args(&[exe, "--quit"])).mode, Mode::Quit);
    assert_eq!(
        second_start(&args(&[exe, "--device", "usb:1:2"]))
            .device
            .as_deref(),
        Some("usb:1:2")
    );
}

#[test]
fn second_start_without_a_switch_only_focuses() {
    assert_eq!(second_start(&args(&["input-tester"])), Launch::default());
    assert_eq!(
        second_start(&[]),
        Launch::default(),
        "no program name at all"
    );
    for refused in [
        &["input-tester", "--verbose"][..],
        &["input-tester", "-keysweeper"],
        &["input-tester", "--test", "--keysweeper"],
        &["input-tester", "--field", "arrows"],
        &["input-tester", "--help"],
    ] {
        assert_eq!(
            second_start(&args(refused)),
            Launch::default(),
            "{refused:?}"
        );
    }
}

#[test]
fn program_name_is_not_an_argument() {
    assert_eq!(second_start(&args(&["--quit"])), Launch::default());
}
