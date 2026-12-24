//! Fixed OS-tool paths and signed executable checks at each VM helper launch.
use super::{code_only, enclosing_fn, Site};

pub(crate) struct HostCommand {
    pub file: &'static str,
    pub function: &'static str,
    pub label: &'static str,
    pub expression: &'static str,
    pub os_path: &'static str,
}

pub(crate) const COMMANDS: &[HostCommand] = &[
    HostCommand {
        file: "elastos-crosvm/src/rootfs.rs",
        function: "get_or_create_data_disk",
        label: "host command #1",
        expression: "Command::new(\"/sbin/mkfs.ext4\")",
        os_path: "/sbin/mkfs.ext4",
    },
    HostCommand {
        file: "elastos-crosvm/src/vm.rs",
        function: "start",
        label: "host command #1",
        expression: "Command::new(executable_path)",
        os_path: "",
    },
    HostCommand {
        file: "elastos-crosvm/src/vm.rs",
        function: "stop",
        label: "host command #1",
        expression: "Command::new(crosvm)",
        os_path: "",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/linux.rs",
        function: "create_rootfs_overlay",
        label: "host command #1",
        expression: "Command::new(crosvm)",
        os_path: "",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/linux.rs",
        function: "setup_check",
        label: "host command #1",
        expression: "Command::new(python)",
        os_path: "/usr/bin/python3",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/linux.rs",
        function: "command",
        label: "host command #1",
        expression: "Command::new(binary)",
        os_path: "",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/linux.rs",
        function: "backend_command",
        label: "host command #1",
        expression: "Command::new(sandbox)",
        // The outer /usr/bin/bwrap is fixed, but /backend is an unchecked
        // vhost-device-vsock release payload. This is an unchecked loader.
        // bwrap executes the backend; its digest is still owed by slice 4.
        os_path: "",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        function: "start_checked",
        label: "host command #1",
        expression: "Command::new(&program)",
        os_path: "",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        function: "verify_virtualization_entitlement",
        label: "host command #1",
        expression: "Command::new(\"/usr/bin/codesign\")",
        os_path: "/usr/bin/codesign",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        function: "verify_virtualization_entitlement",
        label: "host command #2",
        expression: "Command::new(\"/usr/bin/codesign\")",
        os_path: "/usr/bin/codesign",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        function: "overlay_guest_selkies_control_service",
        label: "host command #1",
        expression: "Command::new(&debugfs_program)",
        os_path: "",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        function: "overlay_guest_selkies_control_service",
        label: "host command #2",
        expression: "Command::new(&debugfs_program)",
        os_path: "",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        function: "overlay_guest_file",
        label: "host command #1",
        expression: "Command::new(&debugfs_program)",
        os_path: "",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        function: "overlay_guest_file",
        label: "host command #2",
        expression: "Command::new(&debugfs_program)",
        os_path: "",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        function: "clone_or_copy_writable_rootfs",
        label: "host command #1",
        expression: "Command::new(\"/bin/cp\")",
        os_path: "/bin/cp",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        function: "shutdown_signal_sender_comm",
        label: "host command #1",
        expression: "Command::new(\"/bin/ps\")",
        os_path: "/bin/ps",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        function: "end_left_turn",
        label: "host command #1",
        expression: "Command::new(\"/bin/ps\")",
        os_path: "/bin/ps",
    },
    HostCommand {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        function: "no_process_holds",
        label: "host command #1",
        expression: "Command::new(\"/usr/sbin/lsof\")",
        os_path: "/usr/sbin/lsof",
    },
];

pub(crate) fn is_host_file(file: &str) -> bool {
    file.starts_with("elastos-vz/") || file.starts_with("elastos-crosvm/")
}

/// Discover constructors independently of the list, including output/status starts
/// and commands that later pass through the gated spawn wrapper.
pub(crate) fn sites(file: &str, text: &str) -> Vec<Site> {
    if !is_host_file(file) {
        return Vec::new();
    }
    let code = code_only(text);
    let mut counts = std::collections::BTreeMap::new();
    code.match_indices("Command::new(")
        .map(|(at, _)| {
            let function = enclosing_fn(&code, at);
            let count = counts.entry(function.clone()).or_insert(0);
            *count += 1;
            Site {
                file: file.into(),
                function,
                label: format!("host command #{}", count),
            }
        })
        .collect()
}
