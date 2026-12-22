// The grant guest requests execute, passes its grant to get_did, and checks
// the status, audit id, nonempty reply and trailer before it returns.
pub fn wasm(modular: bool) -> Vec<u8> {
    let uri = "localhost://did/get_did";
    let source = include_str!("../../../../tests/fixtures/components/v2-grant.wat")
        .replace(
            "localhost://Local/SharedByLocalUsersAndBots/Home/note.txt",
            uri,
        )
        .replace(
            "i32.const 57 i32.store",
            &format!("i32.const {} i32.store", uri.len()),
        )
        .replace(
            r#"(data (i32.const 192) "read")"#,
            r#"(data (i32.const 192) "get_did") (data (i32.const 240) "execute")"#,
        )
        .replace("i32.const 76 i32.const 4", "i32.const 76 i32.const 7")
        .replace(r"\c0\00\00\00\04", r"\f0\00\00\00\07")
        .replace("to read", "get DID")
        .replace(r#"{\"max_bytes\":64}"#, "{}")
        .replace("i32.const 96 i32.const 16", "i32.const 96 i32.const 2")
        .replace(
            "i32.add i32.const 64 i32.gt_u",
            "i32.add i32.const 4096 i32.gt_u",
        );
    let source = if modular {
        source
            // The guest imports its internal shim through a pinned interface name.
            .replace(r#""host""#, r#""elastos:core/providers@0.1.0""#)
            .replace("elastos:bus/", "elastos:core/")
            .replace("@2.0.0", "@0.1.0")
    } else {
        source
    };
    wat::parse_str(source).unwrap()
}
