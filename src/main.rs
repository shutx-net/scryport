fn main() {
    let out = serde_json::json!({"ok": true, "version": env!("CARGO_PKG_VERSION")});
    println!("{out}");
}
