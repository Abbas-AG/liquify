//! Liquid Glass lab: every material over a busy backdrop, for screenshots.
//! `cargo run --profile fastrel --example glass_lab [dark]`

slint::slint! {
    export component Lab inherits Window {
        in property <bool> dark;
        in property <angle> light: -135deg;
        width: 1100px;
        height: 720px;
        background: dark ? #101218 : #e9ecf2;
        // Backdrop: stripes, text and colour, so refraction and frost show.
        for i in 22: Rectangle {
            x: i * 50px;
            width: 24px;
            background: mod(i, 3) == 0 ? #ff5a5f : mod(i, 3) == 1 ? #2f80ed : #f2c94c;
        }
        for i in 9: Text {
            x: 20px;
            y: 40px + i * 76px;
            text: "Liquid Glass · Liquify 5.1 · The quick brown fox";
            font-size: 44px;
            font-weight: 800;
            color: dark ? #ffffff : #111111;
        }
        // Clear, large radius
        Rectangle {
            x: 40px; y: 40px; width: 300px; height: 180px;
            border-radius: 36px;
            glass-material: 1; glass-dark: root.dark; glass-refraction: 60px;
            glass-specular: 1.0; glass-light-angle: root.light;
            Text { text: "Clear"; font-size: 22px; font-weight: 700; color: root.dark ? white : #111; }
        }
        // Regular
        Rectangle {
            x: 380px; y: 40px; width: 300px; height: 180px;
            border-radius: 36px;
            glass-material: 2; glass-dark: root.dark; glass-refraction: 60px;
            glass-specular: 1.0; glass-light-angle: root.light;
            Text { text: "Regular"; font-size: 22px; font-weight: 700; color: root.dark ? white : #111; }
        }
        // Tinted regular
        Rectangle {
            x: 720px; y: 40px; width: 300px; height: 180px;
            border-radius: 36px;
            glass-material: 2; glass-dark: root.dark; glass-refraction: 40px;
            glass-tint: #0a84ff;
            Text { text: "Tinted"; font-size: 22px; font-weight: 700; color: white; }
        }
        // Capsules (toolbar-like)
        Rectangle {
            x: 40px; y: 270px; width: 460px; height: 56px;
            border-radius: 28px;
            glass-material: 2; glass-dark: root.dark; glass-refraction: 60px; glass-specular: 1.0; glass-light-angle: root.light;
        }
        Rectangle {
            x: 540px; y: 270px; width: 120px; height: 56px;
            border-radius: 28px;
            glass-material: 1; glass-dark: root.dark; glass-refraction: 60px; glass-specular: 1.0; glass-light-angle: root.light;
        }
        // Small circle button
        Rectangle {
            x: 700px; y: 266px; width: 64px; height: 64px;
            border-radius: 32px;
            glass-material: 1; glass-dark: root.dark; glass-refraction: 60px; glass-specular: 1.0; glass-light-angle: root.light;
            glass-glow: 1.0; glass-glow-x: 20px; glass-glow-y: 20px;
        }
        // Faded glass (opacity) and a scaled one (transform)
        Rectangle {
            x: 800px; y: 260px; width: 220px; height: 80px;
            border-radius: 20px;
            opacity: 0.5;
            glass-material: 2; glass-dark: root.dark; glass-refraction: 30px;
        }
        Rectangle {
            x: 40px; y: 380px; width: 400px; height: 120px;
            border-radius: 28px;
            transform-scale: 1.08;
            glass-material: 1; glass-dark: root.dark; glass-refraction: 40px; glass-specular: 1.0; glass-light-angle: 45deg;
        }
        // Progressive blurs
        Rectangle {
            x: 500px; y: 380px; width: 520px; height: 140px;
            glass-material: 3; backdrop-blur: 20px;
        }
        Rectangle {
            x: 0px; y: parent.height - 160px; width: parent.width; height: 160px;
            glass-material: 4; backdrop-blur: 20px;
        }
        // Plain backdrop blur still works
        Rectangle {
            x: 40px; y: 560px; width: 200px; height: 100px; border-radius: 16px;
            backdrop-blur: 12px; background: #ffffff20;
        }
    }
}

fn main() {
    let lab = Lab::new().unwrap();
    lab.set_dark(std::env::args().any(|a| a == "dark"));
    // `glass_lab [dark] <out.png>`: save one frame and quit.
    if let Some(out) = std::env::args().skip(1).find(|a| a.ends_with(".png")) {
        let weak = lab.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_millis(1500), move || {
            let lab = weak.unwrap();
            eprintln!("glass_lab: snapshot {}x{}", lab.window().size().width, lab.window().size().height);
            let shot = lab.window().take_snapshot().expect("snapshot");
            image::RgbaImage::from_raw(shot.width(), shot.height(), shot.as_bytes().to_vec())
                .expect("pixels")
                .save(&out)
                .expect("save");
            slint::quit_event_loop().unwrap();
        });
    }
    eprintln!("glass_lab: running");
    let result = lab.run();
    eprintln!("glass_lab: event loop ended: {result:?}");
}
