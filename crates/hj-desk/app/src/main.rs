mod demo;
mod deploy;
mod desk;
#[cfg(test)]
mod journey;
#[allow(dead_code, reason = "Frozen shared API for the pane slices")]
mod model;
#[cfg(test)]
mod tests;
mod view_test;

use gpui_kit::AppContext as _;
use hj_desk_core::{cli, config::Config};
use std::process::ExitCode;

fn main() -> ExitCode {
    // The e2e desktop engine launches the app in the background and finds its copy by this token,
    // in the environment and sometimes as the last argument. Such a run must not take the user's focus.
    let harness = std::env::var_os("E2E_DESKTOP_LAUNCH").is_some() || std::env::args().any(|arg| arg.starts_with("-E2EDesktopLaunch="));
    let no_occluded_redraw = std::env::var_os("HJ_DESK_NO_OCCLUDED_REDRAW").is_some_and(|value| value == "1");
    let mut args = Vec::new();
    let mut given = std::env::args().skip(1);
    while let Some(arg) = given.next() {
        // What a launcher adds is not a command: macOS's process serial number, that token,
        // and `-Key value` pairs that set a user default for this launch (`-ApplePersistenceIgnoreState YES`).
        if arg.starts_with("-psn_") || arg.starts_with("-E2EDesktopLaunch=") {
            continue;
        }
        if arg.strip_prefix('-').is_some_and(|key| key.starts_with(|c: char| c.is_ascii_uppercase())) {
            given.next();
            continue;
        }
        args.push(arg);
    }
    // A test harness starts the window with arguments, because it cannot hand an app its environment.
    let mut demo = std::env::var_os("HJ_DESK_DEMO").is_some_and(|value| value == "1");
    let mut explicit_config = false;
    loop {
        match args.first().map(String::as_str) {
            Some("--demo") => demo = true,
            Some("--config") if args.len() > 1 => {
                Config::use_path(args.remove(1).into());
                explicit_config = true;
            }
            _ => break,
        }
        args.remove(0);
    }
    if !args.is_empty() {
        let path = Config::default_path();
        let result = if args.starts_with(&["view".into(), "test".into()]) {
            if demo && !explicit_config {
                Err(anyhow::anyhow!("--demo view test requires --config pointing to a demo sandbox"))
            } else {
                view_test::run(&args[2..], &path, demo)
            }
        } else {
            cli::run(&args, &path)
        };
        return match result {
            Ok(text) => {
                println!("{text}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("hj-desk: {err:#}");
                ExitCode::FAILURE
            }
        };
    }

    // launchd is the parent of an app opened from Finder, the Dock or a launcher, and it hands over a bare PATH.
    // The demo runs its commands in a sandbox of its own.
    if !demo && std::os::unix::process::parent_id() == 1 {
        hj_desk_core::run::adopt_login_path();
    }
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        desk::init(cx);
        let options = desk::window_options(cx);
        let open = gpui_kit::open_window(options, cx, move |window, cx| cx.new(|cx| desk::HjDesk::new(demo, window, cx)));
        cx.spawn(async move |cx| {
            let (window, desk) = open.await.expect("failed to open window");
            if !harness {
                cx.update(|cx| cx.activate(true));
                return;
            }
            if no_occluded_redraw {
                return;
            }
            // gpui builds the accessibility tree only while it draws, and it draws only a window
            // that shows on screen. A harness reads that tree from a window behind the user's,
            // so draw it there too, without presenting. A draw is also what notices that an
            // accessibility client attached, so the loop cannot wait for one before drawing.
            // A change to the Desk draws at once, so new data does not wait for the next tick.
            let (changed, wake) = smol::channel::bounded::<()>(1);
            cx.update(|cx| {
                cx.observe(&desk, move |_, _| {
                    let _ = changed.try_send(());
                })
                .detach();
            });
            loop {
                let tick = cx.background_executor().timer(std::time::Duration::from_millis(100));
                if smol::future::or(wake.recv(), async {
                    tick.await;
                    Ok(())
                })
                .await
                .is_err()
                {
                    break;
                }
                let drawn = window.update(cx, |_, window, cx| {
                    if !window.is_visible() {
                        window.draw(cx).clear(cx);
                    }
                });
                if drawn.is_err() {
                    break;
                }
            }
        })
        .detach();
    });
    ExitCode::SUCCESS
}
