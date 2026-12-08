use super::super::{rights, rights_table::RuntimeProviderId};
#[cfg(target_os = "linux")]
use std::path::Path;

#[test]
fn ipfs_declaration_admits_only_explicit_rights() {
    let provider =
        RuntimeProviderId::path_allow("ipfs-provider").expect("IPFS has a declared-root plan");
    assert!(RuntimeProviderId::from_component_key("ipfs-provider").is_none());
    let admitted = rights::admit_committed(provider);
    assert!(admitted.admits("storage"));
    assert!(admitted.admits("bound-executable"));
    let mut authority = rights::explicit_runtime_grant(provider);
    authority.rights[0].rules.push("(allow default)".into());
    assert!(rights::check_rights_against_runtime_templates(
        provider,
        &authority,
        super::super::rights_table::RIGHTS
    )
    .is_err());
    authority.rights.clear();
    assert!(rights::check_rights_against_runtime_templates(
        provider,
        &authority,
        super::super::rights_table::RIGHTS
    )
    .err()
    .unwrap()
    .contains("ipfs-provider"));
}

// Source-owned inputs: main.rs bind_free_port/kubo_daemon_args and public_store.rs
// PUBLIC_REPO_DIR. Startup is deliberately outside this declaration-only slice.
#[test]
fn ipfs_real_os_repository_and_kubo_boundary() {
    ipfs_probe(true);
}

#[test]
fn ipfs_plan_projection() {
    ipfs_probe(false);
}

fn ipfs_probe(enforce: bool) {
    use super::super::child::Declared;
    use std::path::Path;
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().canonicalize().unwrap();
    let own = data.join("ipfs-repo");
    let sibling = data.join("ipfs-public-repo");
    let tools = data.join("tools");
    for dir in [&own, &sibling, &tools, &data.join("identity")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    for path in [
        own.join("input"),
        sibling.join("input"),
        data.join("identity/device.key"),
    ] {
        std::fs::write(path, b"fixture").unwrap();
    }
    std::os::unix::fs::symlink(sibling.join("input"), own.join("escape")).unwrap();
    let source = data.join("probe.c");
    let probe = data.join("probe");
    std::fs::write(&source, r#"
#include <fcntl.h>
#include <unistd.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <sys/socket.h>
#include <netinet/in.h>
int main(int n, char **v) {
 if(n==1) { char b; return read(0,&b,1)==0 && write(1,"ok",2)==2 ? 0 : 118; }
 if(v[1][0]=='x') { int d=open("/dev/null",O_RDWR|O_CLOEXEC); if(d<0) return 116; int p=fork(),s; if(p==0) { if(dup2(d,0)<0 || dup2(d,1)<0) _exit(117); execl(v[2],v[2],(char*)0); _exit(111); } if(p<0) return 112; waitpid(p,&s,0); return WIFEXITED(s)?WEXITSTATUS(s):113; }
 if(v[1][0]=='n') { int s=socket(AF_INET,SOCK_STREAM,0); struct sockaddr_in a={0}; a.sin_family=AF_INET; a.sin_addr.s_addr=htonl(INADDR_LOOPBACK); a.sin_port=htons(atoi(v[2])); return s>=0 && connect(s,(void*)&a,sizeof(a))==0 ? 0 : 119; }
 int f=open(v[2],v[1][0]=='w'?O_WRONLY|O_CREAT:O_RDONLY,0600);
 if(f<0) return 114;
 if(v[1][0]=='w' && write(f,"ok",2)!=2) return 115;
 close(f); return 0;
}
"#).unwrap();
    let mut cc = std::process::Command::new("cc");
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    cc.arg("-static");
    assert!(cc
        .arg(&source)
        .arg("-o")
        .arg(&probe)
        .status()
        .unwrap()
        .success());
    let kubo = tools.join("kubo");
    let other_binary = tools.join("other");
    std::fs::copy(&probe, &kubo).unwrap();
    std::fs::copy(&probe, &other_binary).unwrap();
    let provider = RuntimeProviderId::path_allow("ipfs-provider").unwrap();
    let admitted = rights::admit_committed(provider);
    let roots = vec![super::DeclaredRoot {
        param: "Repository",
        path: own.clone(),
        write: true,
    }];
    let mut declared = Declared {
        helpers: vec![kubo.clone()],
        tcp_connect: Vec::new(),
    };
    // Keep listeners alive: every port is caller-selected and nonzero.
    let listeners: Vec<_> = if enforce {
        (0..3)
            .map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap())
            .collect()
    } else {
        Vec::new()
    };
    let ports: Vec<_> = if enforce {
        listeners
            .iter()
            .map(|l| l.local_addr().unwrap().port())
            .collect()
    } else {
        vec![u16::MAX - 2, u16::MAX - 1, u16::MAX]
    };
    #[cfg(target_os = "macos")]
    declared.tcp_connect.extend_from_slice(&ports[..2]);
    let build = |roots: &[super::DeclaredRoot], bindings: &Declared| {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            let file = std::fs::File::open(&probe).unwrap();
            super::super::landlock_plan::with_interpreter_fd(file.as_raw_fd(), || {
                super::render_declared_with_helpers_and_plan(
                    provider, &admitted, &data, roots, &probe, 3, bindings,
                )
            })
        }
        #[cfg(target_os = "macos")]
        super::render_declared_with_helpers_and_plan(
            provider, &admitted, &data, roots, &probe, 3, bindings,
        )
    };
    let (confinement, plan) = build(&roots, &declared).unwrap();
    if !enforce {
        assert_eq!(plan.root_dev.len(), 1);
        assert_eq!(plan.rules[0].1, own);
        assert_eq!(plan.rules.len(), plan.held.len());
        assert_eq!(plan.rules.len(), plan.file_pins.len());
        for denied in [&sibling, &other_binary, &data.join("identity/device.key")] {
            assert!(
                plan.rules.iter().all(|r| !denied.starts_with(&r.1)),
                "{} granted",
                denied.display()
            );
        }
    }
    let helper_index = plan
        .rules
        .iter()
        .position(|r| r.0 == "HELPER_EXECUTABLE")
        .unwrap();
    let held = std::fs::File::from(
        plan.held[helper_index]
            .as_ref()
            .unwrap()
            .try_clone()
            .unwrap(),
    );
    use std::os::unix::fs::MetadataExt;
    let named = std::fs::metadata(&kubo).unwrap();
    let actual = held.metadata().unwrap();
    assert_eq!((actual.dev(), actual.ino()), (named.dev(), named.ino()));
    assert_eq!(plan.rules[helper_index].1, kubo);
    assert_eq!(
        plan.rules[helper_index].2,
        super::super::landlock_plan::BINARY
    );
    for (path, mask) in [("/dev/null", 6), ("/dev/urandom", 4)] {
        let index = plan
            .rules
            .iter()
            .position(|r| r.1 == Path::new(path))
            .unwrap();
        assert_eq!(plan.rules[index].2, mask);
        assert!(plan.held[index].is_some());
    }
    assert!(confinement.seatbelt.contains("(allow process-fork)"));
    if enforce {
        #[cfg(target_os = "macos")]
        let run = |mode: &str, path: &Path| {
            let mut cmd = std::process::Command::new("/usr/bin/sandbox-exec");
            cmd.arg("-p").arg(&confinement.seatbelt);
            for rule in plan.rules.iter().take(plan.root_dev.len()) {
                cmd.arg("-D")
                    .arg(format!("{}={}", rule.0, rule.1.display()));
            }
            for (i, path) in confinement.metadata.iter().enumerate() {
                cmd.arg("-D").arg(format!("META_{i}={}", path.display()));
            }
            cmd.arg("-D")
                .arg(format!("PROVIDER_EXECUTABLE={}", probe.display()))
                .arg(&probe)
                .arg(mode)
                .arg(path)
                .status()
                .unwrap()
                .code()
        };
        #[cfg(target_os = "linux")]
        let run = |mode: &str, path: &Path| linux_probe(&plan, &probe, mode, path);
        assert!(confinement.seatbelt.contains("process-fork"));
        assert_eq!(run("r", &own.join("input")), Some(0));
        assert_eq!(run("w", &own.join("output")), Some(0));
        assert_eq!(run("x", &kubo), Some(0));
        assert_eq!(run("r", Path::new("/dev/urandom")), Some(0));
        for denied in [
            sibling.join("input"),
            data.join("identity/device.key"),
            own.join("escape"),
        ] {
            assert_eq!(
                run("r", &denied),
                Some(114),
                "{} readable",
                denied.display()
            );
            assert_eq!(
                run("w", &denied),
                Some(114),
                "{} writable",
                denied.display()
            );
        }
        assert_eq!(run("x", &other_binary), Some(111));
        #[cfg(target_os = "macos")]
        {
            for port in &ports[..2] {
                assert_eq!(run("n", Path::new(&port.to_string())), Some(0));
            }
            assert_eq!(run("n", Path::new(&ports[2].to_string())), Some(119));
        }
    }
    declared.tcp_connect.push(0);
    assert!(build(&roots, &declared).is_err());
    declared.tcp_connect = vec![ports[0]];
    #[cfg(target_os = "linux")]
    assert!(
        build(&roots, &declared).is_err(),
        "Linux refuses IP-unscoped ports"
    );
    declared.tcp_connect.clear();
    let link = data.join("repo-link");
    std::os::unix::fs::symlink(&own, &link).unwrap();
    assert!(build(
        &[super::DeclaredRoot {
            path: link,
            ..roots[0].clone()
        }],
        &declared
    )
    .is_err());
    let link = tools.join("link");
    std::os::unix::fs::symlink(&kubo, &link).unwrap();
    declared.helpers = vec![link];
    assert!(build(&roots, &declared).is_err());
    use std::os::unix::fs::PermissionsExt;
    let key = data.join("identity/device.key");
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o700)).unwrap();
    declared.helpers = vec![key];
    assert!(build(&roots, &declared).is_err());
    declared.helpers = vec![kubo];
    for path in [&data, &data.join("identity")] {
        assert!(build(
            &[super::DeclaredRoot {
                path: path.clone(),
                ..roots[0].clone()
            }],
            &declared
        )
        .is_err());
    }
    // Either private or public repo can be the one declared root.
    let public = [super::DeclaredRoot {
        path: sibling,
        ..roots[0].clone()
    }];
    assert!(build(&public, &declared).is_ok());
}

#[cfg(target_os = "linux")]
fn linux_probe(
    plan: &super::super::landlock_plan::Plan,
    probe: &Path,
    mode: &str,
    path: &Path,
) -> Option<i32> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    // The same path-beneath ABI as the installer, with the plan's held descriptors.
    let mut cmd = std::process::Command::new(probe);
    cmd.arg(mode).arg(path);
    let handled = plan.handled;
    let rules: Vec<_> = plan
        .rules
        .iter()
        .enumerate()
        .map(|(i, r)| {
            (
                r.2,
                plan.held[i]
                    .as_ref()
                    .expect("held plan rule")
                    .try_clone()
                    .unwrap(),
            )
        })
        .collect();
    unsafe {
        cmd.pre_exec(move || {
            #[repr(C)]
            struct Rules {
                fs: u64,
            }
            #[repr(C, packed)]
            struct Rule {
                access: u64,
                fd: i32,
            }
            let attr = Rules { fs: handled };
            let fd = libc::syscall(
                libc::SYS_landlock_create_ruleset,
                &attr,
                std::mem::size_of::<Rules>(),
                0,
            ) as i32;
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            for (access, held) in &rules {
                let attr = Rule {
                    access: *access,
                    fd: held.as_raw_fd(),
                };
                if libc::syscall(libc::SYS_landlock_add_rule, fd, 1, &attr, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                || libc::syscall(libc::SYS_landlock_restrict_self, fd, 0) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            libc::close(fd);
            Ok(())
        });
    }
    cmd.status().expect("Landlock attached").code()
}
