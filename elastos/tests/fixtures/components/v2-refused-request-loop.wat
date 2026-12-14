;; Loop capabilities.request("", [], ""). Each call is refused before a waiter
;; is staged. The loop must still end at the execution bound.
(component
  (import "elastos:bus/types@2.0.0" (instance $types
    (type $error (variant
      (case "denied" string) (case "not-found" string) (case "invalid" string)
      (case "unavailable" string) (case "timeout" string) (case "conflict" string)
      (case "internal" string)))
    (export "bus-error" (type (eq $error)))
    (type $grant (record (field "id" string) (field "resource" string)
      (field "actions" (list string)) (field "expires-at-ms" (option u64))))
    (export "grant" (type (eq $grant)))
    (type $grant-id string)
    (export "grant-id" (type (eq $grant-id)))
    (type $event (variant (case "stop-requested") (case "user-input" (list u8))
      (case "message" (list u8)) (case "grant-revoked" $grant-id)
      (case "opened") (case "closed") (case "pressed" string)))
    (export "event" (type (eq $event)))))
  (alias export $types "bus-error" (type $error))
  (alias export $types "grant" (type $grant))
  (alias export $types "event" (type $event))
  (type $request-result (result $grant (error $error)))
  (type $cap-request (func async (param "resource" string) (param "actions" (list string))
    (param "reason" string) (result $request-result)))
  (import "elastos:bus/capabilities@2.0.0" (instance $caps
    (export "grant" (type (eq $grant)))
    (export "bus-error" (type (eq $error)))
    (export "request" (func (type $cap-request)))))
  (alias export $caps "request" (func $request-f))
  (type $events (stream $event))
  (type $reply (result (error $error)))
  (type $run (func async (param "events" $events) (result $reply)))
  (core module $shim
    (type $request (func (param i32 i32) (result i32)))
    (type $done (func (param i32 i32 i32 i32)))
    (table (export "table") 2 funcref)
    (func (export "request") (type $request)
      local.get 0 local.get 1 i32.const 0 call_indirect (type $request))
    (func (export "done") (type $done)
      local.get 0 local.get 1 local.get 2 local.get 3 i32.const 1 call_indirect (type $done)))
  (core instance $shim-i (instantiate $shim))
  (alias core export $shim-i "request" (core func $shim-request))
  (alias core export $shim-i "done" (core func $shim-done))
  (core instance $host
    (export "request" (func $shim-request))
    (export "done" (func $shim-done)))
  (core module $guest
    (import "host" "request" (func $request (param i32 i32) (result i32)))
    (import "host" "done" (func $done (param i32 i32 i32 i32)))
    (memory (export "memory") 1)
    ;; One refused call lowers one error string. Reuse a single slab so the
    ;; loop cannot run out of memory before the execution bound.
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      local.get 3 i32.eqz if
        i32.const 0
        return
      end
      i32.const 2048)
    (func $spin (result i32)
      (local $code i32)
      (loop $again
        i32.const 64 i32.const 128 call $request local.set $code
        local.get $code i32.const 15 i32.and i32.const 2 i32.eq
        br_if $again)
      local.get $code)
    (func (export "run") (param $stream i32) (result i32)
      local.get $stream drop
      ;; resource, actions and reason are all empty.
      i32.const 64 i32.const 0 i32.store
      i32.const 68 i32.const 0 i32.store
      i32.const 72 i32.const 0 i32.store
      i32.const 76 i32.const 0 i32.store
      i32.const 80 i32.const 0 i32.store
      i32.const 84 i32.const 0 i32.store
      call $spin
      drop
      unreachable)
    (func (export "callback") (param $event i32) (param $handle i32) (param $result i32) (result i32)
      local.get $handle drop
      local.get $event i32.const 1 i32.eq
      if
        local.get $result i32.const 15 i32.and i32.const 2 i32.ne if unreachable end
        call $spin
        drop
      end
      unreachable))
  (core instance $guest-i (instantiate $guest (with "host" (instance $host))))
  (alias core export $guest-i "memory" (core memory $memory))
  (alias core export $guest-i "realloc" (core func $realloc))
  (core func $request (canon lower (func $request-f) (memory $memory) (realloc $realloc) string-encoding=utf8 async))
  (core func $done (canon task.return (result $reply) (memory $memory) string-encoding=utf8))
  (core module $fix
    (import "" "0" (func $request (param i32 i32) (result i32)))
    (import "" "1" (func $done (param i32 i32 i32 i32)))
    (import "" "$imports" (table 2 funcref))
    (elem (i32.const 0) func $request $done))
  (alias core export $shim-i "table" (core table $table))
  (core instance $fix-args
    (export "0" (func $request))
    (export "1" (func $done))
    (export "$imports" (table $table)))
  (core instance $fix-i (instantiate $fix (with "" (instance $fix-args))))
  (alias core export $guest-i "run" (core func $guest-run))
  (alias core export $guest-i "callback" (core func $guest-callback))
  (func $run (type $run) (canon lift (core func $guest-run) (memory $memory) async (callback $guest-callback)))
  (instance $lifecycle (export "run" (func $run)))
  (export "elastos:bus/lifecycle@2.0.0" (instance $lifecycle)))
