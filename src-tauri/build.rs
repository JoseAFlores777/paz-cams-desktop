fn main() {
    // Se leen con option_env! en update.rs: si cambian, hay que recompilar
    // (si no, la caché de cargo dejaría la app con los de la vez anterior).
    for var in ["EL_CALVARIO_REPO", "EL_CALVARIO_UPDATE_TOKEN", "EL_CALVARIO_UPDATER_PUBKEY", "EL_CALVARIO_UPDATE_MANIFEST"] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    tauri_build::build()
}
