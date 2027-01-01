fn main() {
    // Debug info names each element for introspection: the interaction
    // tests (src/ui/ui_tests.rs) find controls by accessible label and
    // click them. It adds element names to the binary, not runtime work.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into()).with_debug_info(true)
        // (A text is the same wherever it stands: src/core/lang.rs.)
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI failed to compile");
    // Windows: the program's icon, version and manifest.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let var = |k: &str| std::env::var(k).unwrap_or_default();
        let out = format!("{}/liquify-res.o", var("OUT_DIR"));
        let version = format!("{}.{}.{}", var("CARGO_PKG_VERSION_MAJOR"), var("CARGO_PKG_VERSION_MINOR"), var("CARGO_PKG_VERSION_PATCH"));
        let windres = std::env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
        let ok = std::process::Command::new(&windres)
            .args(["-I", "packaging/windows", "-D", &format!("VERSION={version}"), "-D", &format!("VERSION_COMMAS={}", version.replace('.', ","))])
            .args(["packaging/windows/liquify.rc", "-O", "coff", "-o", &out])
            .status();
        assert!(ok.is_ok_and(|s| s.success()), "{windres} couldn't compile packaging/windows/liquify.rc");
        println!("cargo:rustc-link-arg-bins={out}");
        println!("cargo:rerun-if-changed=packaging/windows");
    }
}
