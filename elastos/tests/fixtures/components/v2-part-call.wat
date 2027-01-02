;; A Bus v2 app that runs its part `helper` once with the input "A" and ends.
;; It fails unless the part answers "B". A test fills in the part's bytes.
(component
  (import "elastos:core/types@0.1.0" (instance $types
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
      (case "opened") (case "closed") (case "pressed" string) (case "text-submitted" (tuple string string))
      (case "tab-selected" string) (case "confirmed" string)
      (case "toggle-changed" (tuple string bool)) (case "select-changed" (tuple string string))
      (case "cancelled" string) (case "file-picked" (tuple string string))))
    (export "event" (type (eq $event)))))
  (alias export $types "bus-error" (type $error))
  (alias export $types "grant" (type $grant))
  (alias export $types "event" (type $event))

          (type $call (func async (param "name" string) (param "module" (list u8))
            (param "input" (list u8)) (result (result (list u8) (error $error)))))
          (import "elastos:modules/modules@0.1.0" (instance $modules
            (export "bus-error" (type (eq $error))) (export "instantiate" (func (type $call)))))
          (alias export $modules "instantiate" (func $request-f))
          (type $events (stream $event))
  (type $reply (result (error $error)))
  (type $run (func async (param "events" $events) (result $reply)))
  (core module $shim
    (type $request (func (param i32 i32) (result i32)))
    (type $read (func (param i32 i32 i32) (result i32)))
    (type $done (func (param i32 i32 i32 i32)))
    (type $new (func (result i32)))
    (type $join (func (param i32 i32)))
    (table (export "table") 5 funcref)
    (func (export "request") (type $request)
      local.get 0 local.get 1 i32.const 0 call_indirect (type $request))
    (func (export "read") (type $read)
      local.get 0 local.get 1 local.get 2 i32.const 1 call_indirect (type $read))
    (func (export "done") (type $done)
      local.get 0 local.get 1 local.get 2 local.get 3 i32.const 2 call_indirect (type $done))
    (func (export "new") (type $new)
      i32.const 3 call_indirect (type $new))
    (func (export "join") (type $join)
      local.get 0 local.get 1 i32.const 4 call_indirect (type $join)))
  (core instance $shim-i (instantiate $shim))
  (alias core export $shim-i "request" (core func $shim-request))
  (alias core export $shim-i "read" (core func $shim-read))
  (alias core export $shim-i "done" (core func $shim-done))
  (alias core export $shim-i "new" (core func $shim-new))
  (alias core export $shim-i "join" (core func $shim-join))
  (core instance $host
    (export "request" (func $shim-request)) (export "read" (func $shim-read))
    (export "done" (func $shim-done)) (export "new" (func $shim-new))
    (export "join" (func $shim-join)))
  (core module $guest
    (import "elastos:modules/modules@0.1.0" "request" (func $request (param i32 i32) (result i32)))
    (import "elastos:modules/modules@0.1.0" "read" (func $read (param i32 i32 i32) (result i32)))
    (import "elastos:modules/modules@0.1.0" "done" (func $done (param i32 i32 i32 i32)))
    (import "elastos:modules/modules@0.1.0" "new" (func $new (result i32)))
    (import "elastos:modules/modules@0.1.0" "join" (func $join (param i32 i32)))
    (memory (export "memory") 1)
    (data (i32.const 128) "localhost://Local/note.txt")
    (data (i32.const 192) "read")
    (data (i32.const 208) "because")
    (data (i32.const 400) "\c0\00\00\00\04\00\00\00")
    (global $heap (mut i32) (i32.const 4096))
    (global $events (mut i32) (i32.const 0))
    (global $set (mut i32) (i32.const 0))
    (global $saw-stream (mut i32) (i32.const 0))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $ptr i32) (local $mask i32)
      local.get 2 i32.const 1 i32.sub local.set $mask
      global.get $heap local.get $mask i32.add
      local.get $mask i32.const -1 i32.xor
      i32.and local.set $ptr
      local.get $ptr local.get 3 i32.add global.set $heap
      local.get $ptr)
    (func $park (param $handle i32) (result i32)
      local.get $handle global.get $set call $join
      global.get $set i32.const 4 i32.shl i32.const 2 i32.or)

          (data (i32.const 32) "helperA")
          (data (i32.const 512) "PART-BYTES")
          (func $finish (result i32)
            i32.const 64 i32.load8_u if
              i32.const 1 i32.const 68 i32.load8_u i32.const 72 i32.load i32.const 76 i32.load call $done
            else
              i32.const 72 i32.load i32.const 1 i32.ne if unreachable end
              i32.const 68 i32.load i32.load8_u i32.const 66 i32.ne if unreachable end
              i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done
            end i32.const 0)
          (func (export "run") (param i32) (result i32) (local $code i32)
            call $new global.set $set
            i32.const 0 i32.const 32 i32.store i32.const 4 i32.const 6 i32.store
            i32.const 8 i32.const 512 i32.store i32.const 12 i32.const PART-LENGTH i32.store
            i32.const 16 i32.const 38 i32.store i32.const 20 i32.const 1 i32.store
            i32.const 0 i32.const 64 call $request local.tee $code
            i32.const 15 i32.and i32.const 2 i32.eq if call $finish return end
            local.get $code i32.const 4 i32.shr_u call $park)
          (func (export "callback") (param i32 i32 i32) (result i32) call $finish))
          (core instance $guest-i (instantiate $guest (with "elastos:modules/modules@0.1.0" (instance $host))))
  (alias core export $guest-i "memory" (core memory $memory))
  (alias core export $guest-i "realloc" (core func $realloc))
  (core func $request (canon lower (func $request-f) (memory $memory) (realloc $realloc) string-encoding=utf8 async))
  (core func $read (canon stream.read $events (memory $memory) (realloc $realloc) async))
  (core func $done (canon task.return (result $reply) (memory $memory) string-encoding=utf8))
  (core func $new (canon waitable-set.new))
  (core func $join (canon waitable.join))
  (core module $fix
    (import "" "0" (func $request (param i32 i32) (result i32)))
    (import "" "1" (func $read (param i32 i32 i32) (result i32)))
    (import "" "2" (func $done (param i32 i32 i32 i32)))
    (import "" "3" (func $new (result i32)))
    (import "" "4" (func $join (param i32 i32)))
    (import "" "$imports" (table 5 funcref))
    (elem (i32.const 0) func $request $read $done $new $join))
  (alias core export $shim-i "table" (core table $table))
  (core instance $fix-args
    (export "0" (func $request)) (export "1" (func $read))
    (export "2" (func $done)) (export "3" (func $new))
    (export "4" (func $join))
    (export "$imports" (table $table)))
  (core instance $fix-i (instantiate $fix (with "" (instance $fix-args))))
  (alias core export $guest-i "run" (core func $guest-run))
  (alias core export $guest-i "callback" (core func $guest-callback))
  (func $run (type $run) (canon lift (core func $guest-run) (memory $memory) async (callback $guest-callback)))
  (instance $lifecycle (export "run" (func $run)))
  (export "elastos:core/lifecycle@0.1.0" (instance $lifecycle)))
