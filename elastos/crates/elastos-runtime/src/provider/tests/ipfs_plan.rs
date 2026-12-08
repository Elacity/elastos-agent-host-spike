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
#[cfg(target_os = "macos")]
#[test]
fn ipfs_real_os_repository_and_kubo_boundary() {
    ipfs_probe(true);
}

#[test]
fn ipfs_plan_projection() {
    ipfs_probe(
        false,
        #[cfg(target_os = "linux")]
        |_, _, _, _, _| unreachable!("projection only"),
    );
}

pub(in crate::provider) fn ipfs_probe(
    enforce: bool,
    #[cfg(target_os = "linux")] linux_run: fn(
        super::super::landlock_plan::Plan,
        &Path,
        &str,
        &Path,
        Option<&Path>,
    ) -> Option<i32>,
) {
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
        data.join("ipfs-public-coords.json"),
        data.join("ipfs-public-coords.tmp"),
        data.join("ipfs-public-startup.lock"),
        own.join("config"),
        own.join("repo.lock"),
        own.join("config.elastos-tmp"),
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
#include <stdio.h>
#include <unistd.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <sys/socket.h>
#include <netinet/in.h>
#include <errno.h>
#include <spawn.h>
#include <signal.h>
extern char **environ;
int main(int n, char **v) {
 if(n==1) { char b; return read(0,&b,1)==0 && write(1,"ok",2)==2 ? 0 : 118; }
 if(v[1][0]=='x') { posix_spawn_file_actions_t f; posix_spawn_file_actions_init(&f); posix_spawn_file_actions_addopen(&f,0,"/dev/null",O_RDONLY,0); posix_spawn_file_actions_addopen(&f,1,"/dev/null",O_WRONLY,0); pid_t p; char *args[]={v[2],0}; if(posix_spawn(&p,v[2],&f,0,args,environ)) return 111; siginfo_t info={0}; if(waitid(P_PID,p,&info,WEXITED)) return 113; return info.si_code==CLD_EXITED?info.si_status:113; }
 if(v[1][0]=='l') { alarm(3); int c=accept(3,0,0); return c>=0?0:121; }
 if(v[1][0]=='h') return n>=4 && linkat(AT_FDCWD,v[2],AT_FDCWD,v[3],0)==0 ? 0 : 116;
 if(v[1][0]=='m') return n>=4 && rename(v[2],v[3])==0 ? 0 : 117;
 if(v[1][0]=='b' || v[1][0]=='a' || v[1][0]=='z') { int s=socket(AF_INET,SOCK_STREAM,0); if(s<0) return 122; struct sockaddr_in a={0}; a.sin_family=AF_INET; a.sin_addr.s_addr=htonl(v[1][0]=='a'?INADDR_ANY:INADDR_LOOPBACK); a.sin_port=htons(v[1][0]=='z'?0:atoi(v[2])); if(bind(s,(void*)&a,sizeof(a))) return 120; if(listen(s,1)) return 123; return 0; }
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
        tcp_listen: Vec::new(),
    };
    // Keep listeners alive: every port is caller-selected and nonzero.
    let listeners: Vec<_> = if enforce && cfg!(target_os = "macos") {
        (0..3)
            .map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap())
            .collect()
    } else {
        Vec::new()
    };
    let ports: Vec<_> = if !listeners.is_empty() {
        listeners
            .iter()
            .map(|l| l.local_addr().unwrap().port())
            .collect()
    } else {
        vec![u16::MAX - 2, u16::MAX - 1, u16::MAX]
    };
    #[cfg(target_os = "macos")]
    {
        declared.tcp_connect.push(ports[0]);
        declared.tcp_listen.extend_from_slice(&ports[..2]);
    }
    let authority = rights::explicit_runtime_grant(provider);
    let build = |roots: &[super::DeclaredRoot], bindings: &Declared| {
        bindings.check(&admitted)?;
        let input = super::IpfsPlanInput {
            data_dir: data.clone(),
            repository: roots[0].path.clone(),
            kubo: bindings.helpers[0].clone(),
            api_port: ports[0],
            gateway_port: (!roots[0].path.ends_with("ipfs-public-repo")).then_some(ports[1]),
        };
        let render = || {
            super::render_ipfs_plan(&input, &authority, &probe, 3).map(|p| {
                assert_eq!(p.tcp_connect, [ports[0]]);
                let expected = if input.gateway_port.is_some() {
                    vec![ports[0], ports[1]]
                } else {
                    vec![ports[0]]
                };
                assert_eq!(p.tcp_listen, expected);
                (p.confinement, p.plan)
            })
        };
        render()
    };
    let (confinement, plan) = build(&roots, &declared).unwrap();
    assert!(!confinement.seatbelt.contains("network-bind"));
    #[cfg(target_os = "macos")]
    for suffix in ["coords.json", "coords.tmp", "startup.lock"] {
        assert!(confinement
            .metadata
            .contains(&data.join(format!("ipfs-{suffix}"))));
        assert!(!confinement
            .metadata
            .contains(&data.join(format!("ipfs-public-{suffix}"))));
    }
    let input = super::IpfsPlanInput {
        data_dir: data.clone(),
        repository: own.clone(),
        kubo: kubo.clone(),
        api_port: ports[0],
        gateway_port: Some(ports[1]),
    };
    for (api_port, gateway_port) in [
        (0, Some(ports[1])),
        (ports[0], Some(0)),
        (ports[0], Some(ports[0])),
    ] {
        let bad = super::IpfsPlanInput {
            api_port,
            gateway_port,
            ..input_copy(&input)
        };
        assert!(super::render_ipfs_plan(&bad, &authority, &probe, 3).is_err());
    }
    let coord = data.join("ipfs-coords.json");
    std::os::unix::fs::symlink(data.join("identity/device.key"), &coord).unwrap();
    assert!(build(&roots, &declared).is_err());
    std::fs::remove_file(coord).unwrap();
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
        let run_with_dst = |mode: &str, path: &Path, dst: Option<&Path>| {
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
                .arg(path);
            if let Some(dst) = dst {
                cmd.arg(dst);
            }
            let listener = (mode == "l").then(|| {
                std::net::TcpListener::bind(format!("127.0.0.1:{}", path.display())).unwrap()
            });
            if let Some(listener) = &listener {
                use std::os::{fd::AsRawFd, unix::process::CommandExt};
                let fd = listener.as_raw_fd();
                unsafe {
                    cmd.pre_exec(move || {
                        if libc::dup2(fd, 3) < 0 || libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                        Ok(())
                    });
                }
            }
            let mut child = cmd.spawn().unwrap();
            if mode == "l" {
                for _ in 0..100 {
                    if std::net::TcpStream::connect(format!("127.0.0.1:{}", path.display())).is_ok()
                    {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            child.wait().unwrap().code()
        };
        #[cfg(target_os = "linux")]
        let run_with_dst = |mode: &str, path: &Path, dst: Option<&Path>| {
            linux_run(build(&roots, &declared).unwrap().1, &probe, mode, path, dst)
        };
        let run = |mode: &str, path: &Path| run_with_dst(mode, path, None);
        let run2 = |mode: &str, src: &Path, dst: &Path| run_with_dst(mode, src, Some(dst));
        assert!(confinement.seatbelt.contains("process-fork"));
        assert_eq!(run("r", &own.join("input")), Some(0));
        assert_eq!(run("w", &own.join("output")), Some(0));
        for name in ["config", "repo.lock", "config.elastos-tmp"] {
            assert_eq!(run("r", &own.join(name)), Some(0));
            assert_eq!(run("w", &own.join(name)), Some(0));
        }
        #[cfg(target_os = "macos")]
        for suffix in ["coords.json", "coords.tmp", "startup.lock"] {
            let path = data.join(format!("ipfs-{suffix}"));
            assert_eq!(run("w", &path), Some(0));
            assert_eq!(run("r", &path), Some(0));
            for mode in ["r", "w"] {
                assert_eq!(
                    run(mode, &data.join(format!("ipfs-public-{suffix}"))),
                    Some(114)
                );
            }
        }
        #[cfg(target_os = "linux")]
        for suffix in ["coords.json", "coords.tmp", "startup.lock"] {
            assert_eq!(run("w", &data.join(format!("ipfs-{suffix}"))), Some(114));
        }
        // Same-directory controls also work without Landlock REFER authority.
        let link_ok = own.join("link-ok");
        let move_ok = own.join("move-ok");
        assert_eq!(run2("h", &own.join("input"), &link_ok), Some(0));
        assert_eq!(run2("m", &link_ok, &move_ok), Some(0));
        assert!(!link_ok.exists());
        assert_eq!(std::fs::read(&move_ok).unwrap(), b"fixture");
        let key = data.join("identity/device.key");
        let coord = data.join("ipfs-coords.json");
        if coord.exists() {
            std::fs::remove_file(&coord).unwrap();
        }
        for (mode, dst, denied) in [
            ("h", own.join("hard"), 116),
            ("h", coord, 116),
            ("m", own.join("moved"), 117),
        ] {
            use std::os::unix::fs::MetadataExt;
            assert!(!dst.exists());
            assert_eq!(std::fs::read(&key).unwrap(), b"fixture");
            assert_eq!(std::fs::symlink_metadata(&key).unwrap().nlink(), 1);
            let result = run2(mode, &key, &dst);
            assert_eq!(std::fs::read(&key).unwrap(), b"fixture");
            assert_eq!(std::fs::symlink_metadata(&key).unwrap().nlink(), 1);
            assert!(
                !dst.exists(),
                "confined {mode} created {}: {result:?}",
                dst.display()
            );
            assert_eq!(result, Some(denied), "confined {mode}: {}", dst.display());
        }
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
        #[cfg(target_os = "linux")]
        for port in &ports {
            assert_eq!(run("n", Path::new(&port.to_string())), Some(119));
            assert_eq!(run("b", Path::new(&port.to_string())), Some(122));
        }
        #[cfg(target_os = "macos")]
        {
            for port in &ports[..1] {
                assert_eq!(run("n", Path::new(&port.to_string())), Some(0));
            }
            assert_eq!(run("n", Path::new(&ports[1].to_string())), Some(119));
            assert_eq!(run("n", Path::new(&ports[2].to_string())), Some(119));
            drop(listeners);
            for port in &ports[..2] {
                assert_eq!(run("b", Path::new(&port.to_string())), Some(120));
                assert_eq!(run("a", Path::new(&port.to_string())), Some(120));
                assert_eq!(run("l", Path::new(&port.to_string())), Some(0));
            }
            assert_eq!(run("z", Path::new(&ports[0].to_string())), Some(120));
            assert_eq!(run("b", Path::new(&ports[2].to_string())), Some(120));
            // Seatbelt does not police accept() on an inherited socket: listen
            // authority is the socket the Runtime binds and hands over, so the
            // profile must hold no network rule a provider could bind with.
            assert!(!confinement.seatbelt.contains("network-bind"));
            assert!(!confinement.seatbelt.contains("network-inbound"));
        }
    }
    let saved_listen = declared.tcp_listen.clone();
    declared.tcp_listen = vec![0];
    assert!(build(&roots, &declared).is_err());
    declared.tcp_listen = vec![ports[0]; 9];
    assert!(build(&roots, &declared).is_err());
    declared.tcp_listen = vec![ports[0]];
    #[cfg(target_os = "linux")]
    assert!(
        build(&roots, &declared).is_err(),
        "Linux requires loopback netns for listeners"
    );
    declared.tcp_listen = saved_listen;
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

fn input_copy(i: &super::IpfsPlanInput) -> super::IpfsPlanInput {
    super::IpfsPlanInput {
        data_dir: i.data_dir.clone(),
        repository: i.repository.clone(),
        kubo: i.kubo.clone(),
        api_port: i.api_port,
        gateway_port: i.gateway_port,
    }
}

#[test]
fn ipfs_coord_path_requires_an_owned_file_or_absence() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("file");
    let uid = unsafe { libc::geteuid() };
    assert!(super::check_coord_path(&file, uid).is_ok());
    std::fs::write(&file, b"coord").unwrap();
    assert!(super::check_coord_path(&file, uid).is_ok());
    assert!(super::check_coord_path(&file, uid.wrapping_add(1)).is_err());
    assert!(super::check_coord_path(&file.join("coord"), uid).is_err());
    assert!(super::check_coord_path(temp.path(), uid).is_err());
    let link = temp.path().join("link");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    assert!(super::check_coord_path(&link, uid).is_err());
    let hard = temp.path().join("hard");
    std::fs::hard_link(&file, &hard).unwrap();
    assert!(super::check_coord_path(&hard, uid).is_err());
    assert!(super::check_coord_path(&file, uid).is_err());
}

#[test]
fn ipfs_coord_path_refuses_enotdir() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("file");
    std::fs::write(&file, b"coord").unwrap();
    assert!(super::check_coord_path(&file.join("coord"), unsafe { libc::geteuid() }).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn ipfs_public_renderer_inspects_the_executable() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().canonicalize().unwrap();
    // gateway_port None selects the public store, whose repository is ipfs-public-repo.
    let repository = data.join("ipfs-public-repo");
    std::fs::create_dir(&repository).unwrap();
    let exe = data.join("static");
    let mut elf = [0u8; 64];
    elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
    std::fs::write(&exe, elf).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let kubo = data.join("kubo");
    std::fs::copy(&exe, &kubo).unwrap();
    let input = super::IpfsPlanInput {
        data_dir: data.clone(),
        repository,
        kubo: kubo.clone(),
        api_port: 34567,
        gateway_port: None,
    };
    let authority = rights::explicit_runtime_grant(RuntimeProviderId::Ipfs);
    let render = |path: &Path| super::render_ipfs_plan(&input, &authority, path, 3);
    let plan = render(&exe).unwrap();
    assert!(plan
        .plan
        .rules
        .iter()
        .all(|r| r.0 != "LANDLOCK_LOADER_PATHS"));
    let link = data.join("exe-link");
    std::os::unix::fs::symlink(&exe, &link).unwrap();
    assert!(render(&link).is_err());
    assert!(render(&input.repository).is_err());
    let plain = data.join("plain");
    std::fs::write(&plain, [0u8; 64]).unwrap();
    assert!(render(&plain).is_err());
    // A FIFO with no writer is refused as a non-regular file; it must not block open().
    let fifo = data.join("fifo");
    let c_fifo = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
    assert_eq!(
        render(&fifo).err().as_deref(),
        Some("provider executable must be a regular file")
    );
    // Dynamic Kubo requires a loader that a static provider plan does not hold.
    elf[32..40].copy_from_slice(&64u64.to_le_bytes());
    elf[54..56].copy_from_slice(&56u16.to_le_bytes());
    elf[56..58].copy_from_slice(&1u16.to_le_bytes());
    let loader = if cfg!(target_arch = "aarch64") {
        "/lib/ld-linux-aarch64.so.1"
    } else {
        "/lib64/ld-linux-x86-64.so.2"
    };
    let mut dynamic = elf.to_vec();
    dynamic.resize(120, 0);
    dynamic[64..68].copy_from_slice(&3u32.to_le_bytes());
    dynamic[72..80].copy_from_slice(&120u64.to_le_bytes());
    dynamic[96..104].copy_from_slice(&((loader.len() + 1) as u64).to_le_bytes());
    dynamic.extend_from_slice(loader.as_bytes());
    dynamic.push(0);
    std::fs::write(&kubo, dynamic).unwrap();
    assert!(render(&exe).is_err());
}
