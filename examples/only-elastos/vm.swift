// Starts the image in a virtual machine on a Mac and passes http://localhost:8090 on to it.
//
//   vm DISK [STICK]     DISK is changed as a real disk would be; STICK is shown read-only
//
// The words of the box appear here, and what you type goes to the box. The virtual machine starts the way a
// computer does: its firmware (UEFI) reads the disk. It has two processors, 2 GB of memory and a connection
// through this Mac. Apple's Virtualization framework only; start.sh compiles and signs it.
import Foundation
import Virtualization

func stop(_ why: String) -> Never {
    FileHandle.standardError.write(Data("vm: \(why)\n".utf8))
    exit(1)
}

let words = CommandLine.arguments.dropFirst()
guard (1...2).contains(words.count), let disk = words.first else { stop("usage: vm DISK [STICK]") }
let port = UInt16(ProcessInfo.processInfo.environment["ELASTOS_VM_PORT"] ?? "8090") ?? 8090

func drive(_ path: String, readOnly: Bool) -> VZStorageDeviceConfiguration {
    do {
        let file = try VZDiskImageStorageDeviceAttachment(
            url: URL(fileURLWithPath: path), readOnly: readOnly, cachingMode: .automatic, synchronizationMode: .full)
        return VZVirtioBlockDeviceConfiguration(attachment: file)
    } catch { stop("\(path): \(error.localizedDescription)") }
}

let machine = VZVirtualMachineConfiguration()
machine.cpuCount = 2
machine.memorySize = 2 << 30
machine.platform = VZGenericPlatformConfiguration()
let firmware = VZEFIBootLoader()
let memory = URL(fileURLWithPath: disk + ".firmware")
do {
    firmware.variableStore = FileManager.default.fileExists(atPath: memory.path)
        ? VZEFIVariableStore(url: memory) : try VZEFIVariableStore(creatingVariableStoreAt: memory)
} catch { stop("\(memory.path): \(error.localizedDescription)") }
machine.bootLoader = firmware
machine.storageDevices = words.enumerated().map { drive($1, readOnly: $0 > 0) }
let screen = VZVirtioConsoleDeviceSerialPortConfiguration()
screen.attachment = VZFileHandleSerialPortAttachment(
    fileHandleForReading: .standardInput, fileHandleForWriting: .standardOutput)
machine.serialPorts = [screen]
let card = VZVirtioNetworkDeviceConfiguration()
card.attachment = VZNATNetworkDeviceAttachment()
machine.networkDevices = [card]
machine.entropyDevices = [VZVirtioEntropyDeviceConfiguration()]
machine.socketDevices = [VZVirtioSocketDeviceConfiguration()]
do { try machine.validate() } catch { stop(error.localizedDescription) }

final class Ends: NSObject, VZVirtualMachineDelegate {
    func guestDidStop(_ virtualMachine: VZVirtualMachine) { exit(0) }
    func virtualMachine(_ virtualMachine: VZVirtualMachine, didStopWithError error: Error) {
        stop(error.localizedDescription)
    }
}

let box = VZVirtualMachine(configuration: machine)
let ends = Ends()
box.delegate = ends

/// Bytes in both directions until both sides have said all.
func join(_ here: Int32, _ there: Int32, _ done: @escaping () -> Void) {
    let both = DispatchGroup()
    for (from, to) in [(here, there), (there, here)] {
        both.enter()
        Thread.detachNewThread {
            var bytes = [UInt8](repeating: 0, count: 65536)
            copy: while true {
                let got = read(from, &bytes, bytes.count)
                if got <= 0 { break }
                var sent = 0
                while sent < got {
                    let now = bytes.withUnsafeBytes { write(to, $0.baseAddress! + sent, got - sent) }
                    if now <= 0 { break copy }
                    sent += now
                }
            }
            shutdown(to, SHUT_WR)
            both.leave()
        }
    }
    both.notify(queue: .global()) { done() }
}

/// Home in the box takes calls on its direct line to this Mac only. This Mac takes them on localhost only.
func listen() {
    signal(SIGPIPE, SIG_IGN)
    let line = socket(AF_INET, SOCK_STREAM, 0)
    var yes: Int32 = 1
    setsockopt(line, SOL_SOCKET, SO_REUSEADDR, &yes, socklen_t(MemoryLayout<Int32>.size))
    var at = sockaddr_in()
    at.sin_family = sa_family_t(AF_INET)
    at.sin_port = port.bigEndian
    at.sin_addr.s_addr = UInt32(INADDR_LOOPBACK).bigEndian
    let bound = withUnsafePointer(to: &at) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(line, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) }
    }
    guard line >= 0, bound == 0, Darwin.listen(line, 64) == 0 else {
        stop("port \(port) on this Mac is in use, perhaps by a Home of this Mac. Close that one first")
    }
    Thread.detachNewThread {
        while true {
            let call = accept(line, nil, nil)
            if call < 0 { continue }
            DispatchQueue.main.async {
                guard let door = box.socketDevices.first as? VZVirtioSocketDevice else { close(call); return }
                door.connect(toPort: 8090) { result in
                    guard case .success(let home) = result else { close(call); return }
                    join(call, home.fileDescriptor) { close(call); home.close() }
                }
            }
        }
    }
}

listen()
box.start { result in
    if case .failure(let error) = result { stop(error.localizedDescription) }
}
// A box that starts again keeps the same virtual machine; `off` ends it.
RunLoop.main.run()
