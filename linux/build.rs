// Compiles UxPlay's FairPlay ("playfair") C code for the FFI in src/airplay/fairplay.rs.
fn main() {
    let files = [
        "hand_garble.c",
        "modified_md5.c",
        "omg_hax.c",
        "playfair.c",
        "sap_hash.c",
    ];
    let mut b = cc::Build::new();
    for f in files {
        b.file(format!("vendor/playfair/{f}"));
        println!("cargo:rerun-if-changed=vendor/playfair/{f}");
    }
    b.warnings(false).compile("playfair");
}
