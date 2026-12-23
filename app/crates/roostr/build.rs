//! Stamps when the app was built, which tells one installed build from another.

fn main() {
    println!("cargo:rustc-env=ROOSTR_BUILT={}", chrono::Utc::now().format("%Y-%m-%d %H:%M UTC"));
    println!("cargo:rerun-if-changed=src");
}
