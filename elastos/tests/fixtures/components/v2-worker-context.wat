;; runtime.info and identity.context through the worker pipe. The first call
;; blocks in Call::Context. A reply must come back as these exact fields;
;; anything else traps. Stop during that call must end the run.
(component
  (import "elastos:bus/types@2.0.0" (instance $types
    (type $error (variant
      (case "denied" string) (case "not-found" string) (case "invalid" string)
      (case "unavailable" string) (case "timeout" string) (case "conflict" string)
      (case "internal" string)))
    (export "bus-error" (type (eq $error)))
    (type $grant-id string)
    (export "grant-id" (type (eq $grant-id)))
    (type $event (variant (case "stop-requested") (case "user-input" (list u8))
      (case "message" (list u8)) (case "grant-revoked" $grant-id)
      (case "opened") (case "closed") (case "pressed" string)))
    (export "event" (type (eq $event)))))
  (alias export $types "bus-error" (type $error))
  (alias export $types "event" (type $event))
  (type $events (stream $event))
  (type $reply (result (error $error)))
  (type $run (func async (param "events" $events) (result $reply)))
  (import "elastos:bus/runtime@2.0.0" (instance $runtime
    (type $info (record (field "abi" string) (field "runtime-version" string)
      (field "capsule-cid" (option string))))
    (export "runtime-info" (type $public-info (eq $info)))
    (export "info" (func (result $public-info)))))
  (import "elastos:bus/identity@2.0.0" (instance $identity
    (type $context (record (field "principal" (option string)) (field "capsule" string)
      (field "session" string) (field "device" (option string))))
    (export "identity-context" (type $public-context (eq $context)))
    (export "context" (func (result $public-context)))))
  (alias export $runtime "info" (func $info))
  (alias export $identity "context" (func $context))
  (core module $shim
    (type $get (func (param i32)))
    (type $done (func (param i32 i32 i32 i32)))
    (table (export "table") 3 funcref)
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
  (core instance $host
    (export "info" (func $shim-info))
    (export "context" (func $shim-context))
    (export "done" (func $shim-done)))
  (core module $guest
    (import "elastos:bus/types@2.0.0" "info" (func $info (param i32)))
    (import "elastos:bus/types@2.0.0" "context" (func $context (param i32)))
    (import "elastos:bus/types@2.0.0" "done" (func $done (param i32 i32 i32 i32)))
    (memory (export "memory") 1)
    (global $heap (mut i32) (i32.const 1024))
    (data (i32.const 512) "elastos:bus@2.0.0")
    (data (i32.const 544) "cid-9")
    (data (i32.const 560) "person")
    (data (i32.const 576) "guest-capsule")
    (data (i32.const 608) "session-9")
    (data (i32.const 624) "phone")
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $old i32)
      global.get $heap local.tee $old
      local.get 3 i32.add global.set $heap
      local.get $old)
    (func $eq (param $ptr i32) (param $len i32) (param $at i32) (param $n i32) (result i32)
      (local $i i32)
      (if (i32.ne (local.get $len) (local.get $n))
        (then (return (i32.const 0))))
      (loop $scan
        (if (i32.eq (local.get $i) (local.get $n))
          (then (return (i32.const 1))))
        (if (i32.ne
              (i32.load8_u (i32.add (local.get $ptr) (local.get $i)))
              (i32.load8_u (i32.add (local.get $at) (local.get $i))))
          (then (return (i32.const 0))))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $scan))
      (unreachable))
    (func $string-eq (param $record i32) (param $at i32) (param $n i32) (result i32)
      (call $eq
        (i32.load (local.get $record))
        (i32.load offset=4 (local.get $record))
        (local.get $at)
        (local.get $n)))
    (func $some-eq (param $record i32) (param $at i32) (param $n i32) (result i32)
      (if (i32.eqz (i32.load8_u (local.get $record)))
        (then (return (i32.const 0))))
      (call $string-eq (i32.add (local.get $record) (i32.const 4)) (local.get $at) (local.get $n)))
    (func $demand (param $ok i32)
      local.get $ok i32.eqz if unreachable end)
    (func (export "run") (param $stream i32) (result i32)
      local.get $stream drop
      i32.const 256 call $info
      i32.const 320 call $context
      i32.const 256 i32.const 512 i32.const 17 call $string-eq call $demand
      i32.const 272 i32.const 544 i32.const 5 call $some-eq call $demand
      i32.const 320 i32.const 560 i32.const 6 call $some-eq call $demand
      i32.const 332 i32.const 576 i32.const 13 call $string-eq call $demand
      i32.const 340 i32.const 608 i32.const 9 call $string-eq call $demand
      i32.const 348 i32.const 624 i32.const 5 call $some-eq call $demand
      i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done
      i32.const 0)
    (func (export "callback") (param i32) (param i32) (param i32) (result i32)
      unreachable))
  (core instance $guest-i (instantiate $guest (with "elastos:bus/types@2.0.0" (instance $host))))
  (alias core export $guest-i "memory" (core memory $memory))
  (alias core export $guest-i "realloc" (core func $realloc))
  (core func $info-lowered (canon lower (func $info) (memory $memory) (realloc $realloc)))
  (core func $context-lowered (canon lower (func $context) (memory $memory) (realloc $realloc)))
  (core func $done (canon task.return (result $reply) (memory $memory) string-encoding=utf8))
  (core module $fix
    (import "" "0" (func $info (param i32)))
    (import "" "1" (func $context (param i32)))
    (import "" "2" (func $done (param i32 i32 i32 i32)))
    (import "" "$imports" (table 3 funcref))
    (elem (i32.const 0) func $info $context $done))
  (alias core export $shim-i "table" (core table $table))
  (core instance $fix-args
    (export "0" (func $info-lowered))
    (export "1" (func $context-lowered))
    (export "2" (func $done))
    (export "$imports" (table $table)))
  (core instance $fix-i (instantiate $fix (with "" (instance $fix-args))))
  (alias core export $guest-i "run" (core func $guest-run))
  (alias core export $guest-i "callback" (core func $guest-callback))
  (func $run (type $run) (canon lift (core func $guest-run) (memory $memory) async (callback $guest-callback)))
  (instance $lifecycle (export "run" (func $run)))
  (export "elastos:bus/lifecycle@2.0.0" (instance $lifecycle)))
