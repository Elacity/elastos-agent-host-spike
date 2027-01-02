;; Read both public context interfaces across the canonical ABI. Return the
;; guest-observed CID, principal DID, capsule, session and device as an Internal error so the
;; tests can inspect the actual guest bytes through the normal ending path.
;; Wait for one host event before reading, so tests can keep two instances live.
;; A dash represents None; an unbound launch keeps the original four fields.
(component
  (import "elastos:core/types@0.1.0" (instance $types
    (type $error (variant
      (case "denied" string) (case "not-found" string) (case "invalid" string)
      (case "unavailable" string) (case "timeout" string) (case "conflict" string)
      (case "internal" string)))
    (export "bus-error" (type (eq $error)))
    (type $grant-id string)
    (export "grant-id" (type (eq $grant-id)))
    (type $event (variant (case "stop-requested") (case "user-input" (list u8))
      (case "message" (list u8)) (case "grant-revoked" $grant-id)
      (case "opened") (case "closed") (case "pressed" string) (case "text-submitted" (tuple string string))
      (case "tab-selected" string) (case "confirmed" string)
      (case "toggle-changed" (tuple string bool)) (case "select-changed" (tuple string string))
      (case "cancelled" string) (case "file-picked" (tuple string string))))
    (export "event" (type (eq $event)))))
  (alias export $types "bus-error" (type $error))
  (alias export $types "event" (type $event))
  (type $events (stream $event))
  (type $reply (result (error $error)))
  (type $run (func async (param "events" $events) (result $reply)))
  (import "elastos:core/runtime@0.1.0" (instance $runtime
    (type $info (record (field "abi" string) (field "runtime-version" string)
      (field "capsule-cid" (option string))))
    (export "runtime-info" (type $public-info (eq $info)))
    (export "info" (func (result $public-info)))))
  (import "elastos:core/identity@0.1.0" (instance $identity
    (type $context (record (field "principal" (option string))
      (field "principal-did" (option string)) (field "capsule" string)
      (field "session" string) (field "device" (option string))))
    (export "identity-context" (type $public-context (eq $context)))
    (export "context" (func (result $public-context)))))
  (alias export $runtime "info" (func $info))
  (alias export $identity "context" (func $context))
  (core module $shim
    (type $get (func (param i32)))
    (type $done (func (param i32 i32 i32 i32)))
    (type $read (func (param i32 i32 i32) (result i32)))
    (type $new (func (result i32)))
    (type $join (func (param i32 i32)))
    (table (export "table") 6 funcref)
    (func (export "read") (type $read)
      local.get 0 local.get 1 local.get 2 i32.const 3 call_indirect (type $read))
    (func (export "new") (type $new)
      i32.const 4 call_indirect (type $new))
    (func (export "join") (type $join)
      local.get 0 local.get 1 i32.const 5 call_indirect (type $join))
    (func (export "info") (type $get)
      local.get 0 i32.const 0 call_indirect (type $get))
    (func (export "context") (type $get)
      local.get 0 i32.const 1 call_indirect (type $get))
    (func (export "done") (type $done)
      local.get 0 local.get 1 local.get 2 local.get 3 i32.const 2 call_indirect (type $done)))
  (core instance $shim-i (instantiate $shim))
  (alias core export $shim-i "info" (core func $shim-info))
  (alias core export $shim-i "context" (core func $shim-context))
  (alias core export $shim-i "done" (core func $shim-done))
  (alias core export $shim-i "read" (core func $shim-read))
  (alias core export $shim-i "new" (core func $shim-new))
  (alias core export $shim-i "join" (core func $shim-join))
  (core instance $host
    (export "read" (func $shim-read))
    (export "new" (func $shim-new))
    (export "join" (func $shim-join))
    (export "info" (func $shim-info))
    (export "context" (func $shim-context))
    (export "done" (func $shim-done)))
  (core module $guest
    (import "elastos:core/types@0.1.0" "read" (func $read (param i32 i32 i32) (result i32)))
    (import "elastos:core/types@0.1.0" "new" (func $new (result i32)))
    (import "elastos:core/types@0.1.0" "join" (func $join (param i32 i32)))
    (import "elastos:core/types@0.1.0" "info" (func $info (param i32)))
    (import "elastos:core/types@0.1.0" "context" (func $context (param i32)))
    (import "elastos:core/types@0.1.0" "done" (func $done (param i32 i32 i32 i32)))
    (global $events (mut i32) (i32.const 0))
    (global $set (mut i32) (i32.const 0))
    (memory (export "memory") 1)
    (global $heap (mut i32) (i32.const 1024))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $old i32)
      global.get $heap local.tee $old
      local.get 3 i32.add global.set $heap
      local.get $old)
    (global $out (mut i32) (i32.const 4096))
    (func $append (param $ptr i32) (param $len i32)
      global.get $out local.get $ptr local.get $len memory.copy
      global.get $out local.get $len i32.add global.set $out)
    (func $string (param $record i32)
      local.get $record i32.load
      local.get $record i32.load offset=4 call $append)
    (func $optional (param $record i32)
      local.get $record i32.load
      if
        local.get $record i32.const 4 i32.add call $string
      else
        global.get $out i32.const 45 i32.store8
        global.get $out i32.const 1 i32.add global.set $out
      end)
    (func $pipe
      global.get $out i32.const 124 i32.store8
      global.get $out i32.const 1 i32.add global.set $out)
    (func $report (result i32)
      i32.const 256 call $info
      i32.const 320 call $context
      ;; runtime-info: ABI(0), version(8), optional CID(16).
      i32.const 272 call $optional
      call $pipe
      ;; principal(0), principal-did(12), capsule(24), session(32), device(40).
      i32.const 332 i32.load8_u
      if i32.const 332 call $optional call $pipe end
      i32.const 344 call $string
      call $pipe
      i32.const 352 call $string
      call $pipe
      i32.const 360 call $optional
      i32.const 1 i32.const 6 i32.const 4096
      global.get $out i32.const 4096 i32.sub call $done
      i32.const 0)
    (func (export "run") (param $stream i32) (result i32)
      local.get $stream global.set $events
      call $new global.set $set
      global.get $events i32.const 128 i32.const 1 call $read
      i32.const -1 i32.eq
      if
        global.get $events global.get $set call $join
        global.get $set i32.const 4 i32.shl i32.const 2 i32.or return
      end
      call $report)
    (func (export "callback") (param $event i32) (param i32) (param $result i32) (result i32)
      local.get $event i32.const 2 i32.ne if unreachable end
      local.get $result i32.const 15 i32.and if unreachable end
      call $report))
  (core instance $guest-i (instantiate $guest (with "elastos:core/types@0.1.0" (instance $host))))
  (alias core export $guest-i "memory" (core memory $memory))
  (alias core export $guest-i "realloc" (core func $realloc))
  (core func $info-lowered (canon lower (func $info) (memory $memory) (realloc $realloc)))
  (core func $context-lowered (canon lower (func $context) (memory $memory) (realloc $realloc)))
  (core func $done (canon task.return (result $reply) (memory $memory) string-encoding=utf8))
  (core func $read (canon stream.read $events (memory $memory) (realloc $realloc) async))
  (core func $new (canon waitable-set.new))
  (core func $join (canon waitable.join))
  (core module $fix
    (import "" "0" (func $info (param i32)))
    (import "" "1" (func $context (param i32)))
    (import "" "2" (func $done (param i32 i32 i32 i32)))
    (import "" "3" (func $read (param i32 i32 i32) (result i32)))
    (import "" "4" (func $new (result i32)))
    (import "" "5" (func $join (param i32 i32)))
    (import "" "$imports" (table 6 funcref))
    (elem (i32.const 0) func $info $context $done $read $new $join))
  (alias core export $shim-i "table" (core table $table))
  (core instance $fix-args
    (export "0" (func $info-lowered)) (export "1" (func $context-lowered))
    (export "3" (func $read)) (export "4" (func $new)) (export "5" (func $join))
    (export "2" (func $done)) (export "$imports" (table $table)))
  (core instance $fix-i (instantiate $fix (with "" (instance $fix-args))))
  (alias core export $guest-i "run" (core func $guest-run))
  (alias core export $guest-i "callback" (core func $guest-callback))
  (func $run (type $run) (canon lift (core func $guest-run) (memory $memory) async (callback $guest-callback)))
  (instance $lifecycle (export "run" (func $run)))
  (export "elastos:core/lifecycle@0.1.0" (instance $lifecycle)))
