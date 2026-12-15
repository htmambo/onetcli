fn main() {
    println!("cargo:rerun-if-env-changed=OMNIHUB_RELEASE_PUBLIC_KEYS");
    // S-3：release 构建未注入签名公钥时给出明确警告。
    // 不 panic——本地开发者可能只需无签名构建；发布 CI 必须注入该变量。
    if option_env!("OMNIHUB_RELEASE_PUBLIC_KEYS")
        .unwrap_or("")
        .trim()
        .is_empty()
        && std::env::var("CARGO_PROFILE").as_deref() == Ok("release")
    {
        println!(
            "cargo:warning=OMNIHUB_RELEASE_PUBLIC_KEYS is not set; this release build has NO Ed25519 signature verification (SHA-256 only)."
        );
    }
    #[cfg(target_os = "windows")]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../resources/windows/omnihub.ico");
        res.set("ProductName", "OmniHub");
        res.set(
            "FileDescription",
            "OmniHub - Database, SSH, Terminal, AI Tools",
        );
        res.set("LegalCopyright", "Copyright (c) 2025 OmniHub");
        res.compile().expect("Failed to compile Windows resources");
    }
}
