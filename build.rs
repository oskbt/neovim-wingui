fn main() {
    // exe にアイコン (リソース ID 1) とバージョン情報を埋め込む
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon_with_id("assets/icon.ico", "1");
    res.set("ProductName", "neovim-wingui");
    res.set("FileDescription", "Neovim GUI for Windows");
    if let Err(e) = res.compile() {
        println!("cargo:warning=リソースの埋め込みに失敗: {e}");
    }
}
