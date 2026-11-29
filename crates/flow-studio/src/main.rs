#[cfg(not(target_arch = "wasm32"))]
fn main() {
    flow_studio::run_native();
}

#[cfg(target_arch = "wasm32")]
fn main() {}
