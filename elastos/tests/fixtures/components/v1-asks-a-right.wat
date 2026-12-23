;; A small Bus v1 guest that asks its owner for one right, waits for the answer
;; and ends.
(component
  (import "elastos:bus/types@1.0.0" (instance $types
    (type $bus-error (variant
      (case "denied" string) (case "not-found" string) (case "invalid" string)
      (case "unavailable" string) (case "timeout" string) (case "internal" string)))
    (export "bus-error" (type (eq $bus-error)))
    (type $request (record
      (field "resource" string) (field "actions" (list string)) (field "reason" string)))
    (export "capability-request" (type (eq $request)))
    (type $grant (record
      (field "id" string) (field "resource" string) (field "actions" (list string))
      (field "expires-at-ms" (option u64))))
    (export "capability-grant" (type (eq $grant)))))
  (alias export $types "bus-error" (type $bus-error))
  (alias export $types "capability-request" (type $request))
  (alias export $types "capability-grant" (type $grant))
  (import "elastos:bus/capabilities@1.0.0" (instance $capabilities
    (export "bus-error" (type $error (eq $bus-error)))
    (export "capability-grant" (type $given (eq $grant)))
    (export "capability-request" (type $asked (eq $request)))
    (export "request" (func (param "request" $asked) (result (result $given (error $error)))))))
  (alias export $capabilities "request" (func $request))
  (core module $room
    (memory (export "memory") 1)
    (data (i32.const 0) "localhost://Local/a.md")
    (data (i32.const 32) "read")
    ;; The list of one action: where it is and its length.
    (data (i32.const 40) "\20\00\00\00\04\00\00\00")
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) (i32.const 1024)))
  (core instance $room-i (instantiate $room))
  (alias core export $room-i "memory" (core memory $memory))
  (alias core export $room-i "realloc" (core func $realloc))
  (core func $request-l (canon lower (func $request)
    (memory $memory) (realloc $realloc) string-encoding=utf8))
  (core instance $host (export "request" (func $request-l)))
  (core module $guest
    (import "elastos:bus/capabilities@1.0.0" "request"
      (func $request (param i32 i32 i32 i32 i32 i32 i32)))
    (func (export "run") (result i32)
      (call $request
        (i32.const 0) (i32.const 22) (i32.const 40) (i32.const 1)
        (i32.const 32) (i32.const 4) (i32.const 128))
      (i32.const 0)))
  (core instance $guest-i (instantiate $guest
    (with "elastos:bus/capabilities@1.0.0" (instance $host))))
  (alias core export $guest-i "run" (core func $guest-run))
  (func $run (result (result (error $bus-error)))
    (canon lift (core func $guest-run) (memory $memory)))
  (instance $lifecycle (export "run" (func $run)))
  (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))
