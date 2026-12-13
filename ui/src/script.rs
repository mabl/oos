// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The command script path of oos-ui: screen, optional GPU helper and replies.

use super::*;

pub(super) fn run(ui: &mut Ui, args: &[String], script: &str) {
    // host test runs store next to the script (build.sh: target/test-shots)
    if let Some(d) = std::path::Path::new(script).parent().filter(|d| !d.as_os_str().is_empty()) {
        ui.files.dir = d.to_path_buf();
    }
    if let Some(d) = arg(args, "--store-dir") {
        ui.files.dir = d.into();
    }
    // another screen than the panel (host only: the device shows the panel it has)
    if let Some(s) = arg(args, "--size") {
        match ui::Screen::parse(&s) {
            Some(scr) => ui.scr = scr,
            None => {
                let min = ui::Screen::PANEL;
                eprintln!("oos-ui: --size {}: give WIDTHxHEIGHT, at least {}x{}", s, min.w, min.h);
                exit_released(ui, 2);
            }
        }
    }
    // `--gpu HELPER`: the picture through the GPU helper, read back every frame (host tests in a container)
    let gpu = arg(args, "--gpu").map(|h| {
        let mut g = gpu::Gpu::start(&h).unwrap_or_else(|e| {
            eprintln!("oos-ui: --gpu: {}", e);
            exit_released(ui, 2)
        });
        g.target_memory(0, ui.scr.w, ui.scr.h).unwrap_or_else(|e| {
            eprintln!("oos-ui: --gpu: {}", e);
            exit_released(ui, 2)
        });
        g
    });
    run_script(ui, script, gpu);
}

fn run_script(ui: &mut Ui, path: &str, mut gpu: Option<gpu::Gpu>) {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("oos-ui: --script {}: {}", path, e);
        exit_released(ui, 2)
    });
    let mut cv = Canvas::new(ui.scr.w, ui.scr.h);
    let mut gl = GpuLayers::new(ui.scr.w, ui.scr.h);
    // with --gpu, `OOS_GPU_HDMI=1920x1080 OOS_GPU_HDMI_MODE=Mirror|Waveform|Layout`: each shot also writes the
    // monitor's picture as the GPU puts it together (`<shot>-hdmi.ppm`)
    let hdmi = std::env::var("OOS_GPU_HDMI").ok().and_then(|s| ui::Screen::parse(&s)).filter(|_| gpu.is_some());
    if let Some(m) = std::env::var("OOS_GPU_HDMI_MODE")
        .ok()
        .and_then(|v| model::HDMI_MODES.iter().copied().find(|x| format!("{:?}", x) == v))
    {
        ui.m.hdmi = m;
    }
    let (mut gl_view, mut gl_head, mut hdmi_cv) = (GpuLayers::new(1, 1), None, hdmi.map(|s| Canvas::new(s.w, s.h)));
    if let (Some(g), Some(s)) = (gpu.as_mut(), hdmi) {
        if let Err(e) = g.target_memory(2, s.w, s.h) {
            eprintln!("oos-ui: GPU HDMI target: {}", e);
            exit_released(ui, 3);
        }
    }
    ui.info = "host test run".into();
    let mut shot_n = 0;
    // for the script command `scpi`: the interpreter without a port
    let mut scpi = scpi::Scpi::open(0);
    // one frame: on the CPU, or in layers through the GPU and read back
    fn frame(ui: &mut Ui, cv: &mut Canvas, gpu: &mut Option<gpu::Gpu>, gl: &mut GpuLayers, shot_n: &mut u32) {
        ui.step(1.0 / 30.0);
        ui.hdmi.snap_want = std::env::var_os("OOS_GPU_HDMI").is_some();
        match gpu.as_mut() {
            Some(g) => {
                if let Err(e) = gl.compose(ui, g, cv, 0, true) {
                    eprintln!("oos-ui: GPU frame: {}", e);
                    exit_released(ui, 3);
                }
            }
            None => ui.render(cv),
        }
        if let Some(p) = ui.asks.shot.take() {
            save_shot(ui, cv, p, shot_n);
        }
        if let Some(p) = ui.asks.report.take() {
            save_report(ui, cv, &p);
        }
    }
    frame(ui, &mut cv, &mut gpu, &mut gl, &mut shot_n);
    // SIGTERM or SIGINT ends the script before its next command or frame; the caller releases the acquisition
    'script: for line in text.lines() {
        if ui.asks.quit || stop_signalled() {
            break;
        }
        match cmd::run(ui, line) {
            cmd::Out::Frames(n) => {
                for _ in 0..n {
                    if stop_signalled() {
                        break 'script;
                    }
                    frame(ui, &mut cv, &mut gpu, &mut gl, &mut shot_n);
                }
            }
            cmd::Out::Shot(p) => {
                frame(ui, &mut cv, &mut gpu, &mut gl, &mut shot_n);
                if let Err(e) = cmd::write_ppm(&cv, &p) {
                    eprintln!("oos-ui: shot {}: {}", p, e);
                    exit_released(ui, 3);
                }
                println!("shot {}", p);
                if let (Some(g), Some(hc)) = (gpu.as_mut(), hdmi_cv.as_mut()) {
                    let (w, h) = (hc.w, hc.h);
                    if let Err(e) = hdmi_gpu_frame(ui, g, &gl, &mut gl_view, &mut gl_head, (w, h), (2, true))
                        .and_then(|t| g.collect(t, Some(hc)))
                    {
                        eprintln!("oos-ui: GPU HDMI: {}", e);
                        exit_released(ui, 3);
                    }
                    let hdmi_shot = p.replace(".ppm", "-hdmi.ppm");
                    if let Err(e) = cmd::write_ppm(hc, &hdmi_shot) {
                        eprintln!("oos-ui: shot {}: {}", hdmi_shot, e);
                        exit_released(ui, 3);
                    }
                    // OOS_GPU_TIMES=<file>: the helper's time of the last panel frame and of this monitor frame, a
                    // line per shot (gpu/test-host.sh: the monitor's cost per pixel against the panel's)
                    if let Some(f) = std::env::var_os("OOS_GPU_TIMES") {
                        use std::io::Write;
                        let line = format!("{:.3} {:.3}\n", g.times.panel, g.times.monitor);
                        let _ = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(f)
                            .and_then(|mut f| f.write_all(line.as_bytes()));
                    }
                }
            }
            cmd::Out::Scpi(path, message) => {
                // an answer that waits for an operation (`*OPC?` after `:SINGle`) gets frames until it is there; the
                // bound is a number of frames, not a time
                let mut program = scpi::Program::new(&message);
                let mut answer = scpi.poll_program(ui, &cv, &mut program);
                for _ in 0..600 {
                    if answer.is_some() {
                        break;
                    }
                    if stop_signalled() {
                        break 'script;
                    }
                    frame(ui, &mut cv, &mut gpu, &mut gl, &mut shot_n);
                    answer = scpi.poll_program(ui, &cv, &mut program);
                }
                use std::io::Write;
                // the message, then its answer on lines of its own; an empty answer is an empty line
                let answer = answer.unwrap_or_else(|| b"(no answer after 600 frames)".to_vec());
                let mut out = format!("> {}\n", message).into_bytes();
                out.extend_from_slice(&answer);
                if answer.last() != Some(&b'\n') {
                    out.push(b'\n');
                }
                let file = std::fs::OpenOptions::new().create(true).append(true).open(&path);
                if let Err(e) = file.and_then(|mut f| f.write_all(&out)) {
                    eprintln!("oos-ui: scpi answers {}: {}", path, e);
                    exit_released(ui, 3);
                }
            }
            cmd::Out::None => {}
        }
    }
}
