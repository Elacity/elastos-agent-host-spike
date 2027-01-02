;; A real Bus v2 random caller. Tests replace $requested with the request size.
(component
  (import "elastos:core/random@0.1.0" (instance $random
    (export "fill" (func (param "len" u32) (result (list u8))))))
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
  (alias export $random "fill" (func $fill-f))
  (alias export $types "bus-error" (type $error))
  (alias export $types "event" (type $event))
  (type $events (stream $event))
  (type $reply (result (error $error)))
  (type $run (func async (param "events" $events) (result $reply)))
  (core module $shim
    (type $fill (func (param i32 i32)))
    (type $done (func (param i32 i32 i32 i32)))
    (table (export "table") 2 funcref)
    (func (export "0") (type $fill)
      local.get 0 local.get 1 i32.const 0 call_indirect (type $fill))
    (func (export "1") (type $done)
      local.get 0 local.get 1 local.get 2 local.get 3
      i32.const 1 call_indirect (type $done)))
  (core instance $shim-i (instantiate $shim))
  (core module $guest
    (import "" "0" (func $fill (param i32 i32)))
    (import "" "1" (func $done (param i32 i32 i32 i32)))
    (memory (export "memory") 3)
    (global $heap (mut i32) (i32.const 1024))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $old i32)
      global.get $heap local.tee $old
      local.get 3 i32.add global.set $heap local.get $old)
    (func (export "run") (param i32) (result i32)
      (local $i i32) (local $any i32) (local $different i32)
      ;; Both calls must return the full requested list through canonical ABI.
      i32.const $requested i32.const 0 call $fill
      i32.const 4 i32.load i32.const $requested i32.ne if unreachable end
      i32.const $requested i32.const 8 call $fill
      i32.const 12 i32.load i32.const $requested i32.ne if unreachable end
      (loop $check
        local.get $any
        i32.const 0 i32.load local.get $i i32.add i32.load8_u
        i32.or local.set $any
        local.get $different
        i32.const 0 i32.load local.get $i i32.add i32.load8_u
        i32.const 8 i32.load local.get $i i32.add i32.load8_u
        i32.xor i32.or local.set $different
        local.get $i i32.const 1 i32.add local.tee $i
        i32.const $requested i32.lt_u br_if $check)
      local.get $any i32.eqz if unreachable end
      local.get $different i32.eqz if unreachable end
      i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done
      i32.const 0)
    (func (export "callback") (param i32 i32 i32) (result i32) unreachable))
  (core instance $guest-i (instantiate $guest (with "" (instance $shim-i))))
  (alias core export $guest-i "memory" (core memory $memory))
  (alias core export $guest-i "realloc" (core func $realloc))
  (core func $fill (canon lower (func $fill-f) (memory $memory) (realloc $realloc)))
  (core func $done (canon task.return (result $reply) (memory $memory) string-encoding=utf8))
  (core module $fix
    (import "" "0" (func $fill (param i32 i32)))
    (import "" "1" (func $done (param i32 i32 i32 i32)))
    (import "" "$imports" (table 2 funcref))
    (elem (i32.const 0) func $fill $done))
  (core instance $fix-args
    (export "0" (func $fill)) (export "1" (func $done))
    (export "$imports" (table $shim-i "table")))
  (core instance $fix-i (instantiate $fix (with "" (instance $fix-args))))
  (alias core export $guest-i "callback" (core func $callback))
  (func $run (type $run)
    (canon lift (core func $guest-i "run") (memory $memory) async
      (callback $callback)))
  (instance $lifecycle (export "run" (func $run)))
  (export "elastos:core/lifecycle@0.1.0" (instance $lifecycle)))
