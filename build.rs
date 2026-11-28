fn main() {
    // Debug info names each element for introspection: the interaction
    // tests (src/ui/ui_tests.rs) find controls by accessible label and
    // click them. It adds element names to the binary, not runtime work.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into()).with_debug_info(true);
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI failed to compile");
}
