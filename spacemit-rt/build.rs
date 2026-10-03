use std::env;

fn main() {
    println!("cargo:rerun-if-env-changed=CARGO_ENCODED_RUSTFLAGS");
    let target = env::var("TARGET").unwrap();
    // Rust's stable cfg(target_feature) does not expose RISC-V F/D. Check the
    // built-in target ABI instead. Custom/soft-float startup targets are not supported.
    if target.starts_with("riscv") {
        if env::var_os("CARGO_FEATURE_N308").is_some() {
            assert_eq!(
                target, "riscv32imafc-unknown-none-elf",
                "N308 requires ilp32f"
            );
        }
        if env::var_os("CARGO_FEATURE_RT24_CORE0").is_some()
            || env::var_os("CARGO_FEATURE_RT24_CORE1").is_some()
        {
            assert_eq!(target, "riscv64gc-unknown-none-elf", "RT24 requires lp64d");
        }
    }
}
