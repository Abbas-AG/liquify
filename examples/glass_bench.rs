//! Glass cost bench: N glass surfaces over a busy backdrop, redrawn every
//! frame, each frame timed to GPU completion (glFinish).
//! `BENCH_N=12 BENCH_MAT=1 BENCH_W=200 BENCH_H=80 cargo run --profile fastrel --example glass_bench`
//! BENCH_MAT: 0 none, 1 clear, 2 regular, 3 progressive, 9 backdrop-blur (Slint's own).

slint::slint! {
    export component Bench inherits Window {
        in property <int> n: 12;
        in property <int> mat: 1;
        in property <length> gw: 200px;
        in property <length> gh: 80px;
        width: 1280px;
        height: 820px;
        background: #101218;
        for i in 26: Rectangle {
            x: i * 50px;
            width: 24px;
            background: mod(i, 3) == 0 ? #ff5a5f : mod(i, 3) == 1 ? #2f80ed : #f2c94c;
        }
        for i in 10: Text { x: 20px; y: 20px + i * 80px; text: "Liquid Glass · Liquify · The quick brown fox jumps"; font-size: 40px; color: white; }
        // something moving every frame, so every frame is drawn
        Rectangle {
            x: mod(animation-tick() / 4ms, 1200) * 1px;
            y: 2px;
            width: 40px;
            height: 6px;
            background: white;
        }
        for i in root.n: Rectangle {
            x: 20px + mod(i, 5) * (root.gw + 20px);
            y: 30px + floor(i / 5) * (root.gh + 20px);
            width: root.gw;
            height: root.gh;
            border-radius: min(self.width, self.height) / 2.5;
            glass-material: root.mat >= 1 && root.mat <= 4 ? root.mat : 0;
            backdrop-blur: root.mat == 9 ? 12px : root.mat >= 3 ? 20px : 0px;
            glass-refraction: 30px;
            glass-dark: true;
            glass-specular: 1.0;
        }
    }
}

fn env(k: &str, d: f32) -> f32 {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
}

fn main() {
    let b = Bench::new().unwrap();
    b.set_n(env("BENCH_N", 12.0) as i32);
    b.set_mat(env("BENCH_MAT", 1.0) as i32);
    b.set_gw(env("BENCH_W", 200.0));
    b.set_gh(env("BENCH_H", 80.0));
    let frames = std::rc::Rc::new(std::cell::RefCell::new(Vec::<f64>::new()));
    let cpu = std::rc::Rc::new(std::cell::RefCell::new(Vec::<f64>::new()));
    let c2 = cpu.clone();
    let mut finish: Option<unsafe extern "C" fn()> = None;
    let mut start = None;
    let f2 = frames.clone();
    b.window()
        .set_rendering_notifier(move |state, api| {
            if finish.is_none()
                && let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = api
            {
                let p = get_proc_address(c"glFinish");
                finish = Some(unsafe { std::mem::transmute::<*const std::ffi::c_void, unsafe extern "C" fn()>(p) });
            }
            match state {
                slint::RenderingState::BeforeRendering => start = Some(std::time::Instant::now()),
                slint::RenderingState::AfterRendering => {
                    if let Some(s) = start {
                        c2.borrow_mut().push(s.elapsed().as_secs_f64() * 1000.0);
                    }
                    if let Some(f) = finish {
                        unsafe { f() };
                    }
                    if let Some(s) = start.take() {
                        let mut v = f2.borrow_mut();
                        v.push(s.elapsed().as_secs_f64() * 1000.0);
                        if v.len() == 400 {
                            let mut w: Vec<f64> = v[100..].to_vec();
                            w.sort_by(|a, b| a.total_cmp(b));
                            let p = |q: f64| w[((w.len() - 1) as f64 * q) as usize];
                            let mut c: Vec<f64> = c2.borrow()[100..].to_vec();
                            c.sort_by(|a, b| a.total_cmp(b));
                            println!("  cpu (before glFinish) p50 {:.3}", c[c.len() / 2]);
                            println!(
                                "n={} mat={} {}x{}: frame ms p50 {:.3} p95 {:.3}",
                                env("BENCH_N", 12.0),
                                env("BENCH_MAT", 1.0),
                                env("BENCH_W", 200.0),
                                env("BENCH_H", 80.0),
                                p(0.5),
                                p(0.95)
                            );
                            let _ = slint::quit_event_loop();
                        }
                    }
                }
                _ => {}
            }
        })
        .unwrap();
    b.run().unwrap();
}
