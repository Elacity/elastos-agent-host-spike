;; A small Bus v1 guest that never returns. Almost all of its time passes in the
;; host, which answers `info`, so it is still there long after a loop without
;; calls has used up its fuel.
(component
  (import "elastos:bus/types@1.0.0" (instance $types
    (type $bus-error (variant
      (case "denied" string) (case "not-found" string) (case "invalid" string)
      (case "unavailable" string) (case "timeout" string) (case "internal" string)))
    (export "bus-error" (type (eq $bus-error)))
    (type $runtime-info (record (field "abi" string) (field "runtime-version" string)))
    (export "runtime-info" (type (eq $runtime-info)))))
  (alias export $types "bus-error" (type $bus-error))
  (alias export $types "runtime-info" (type $runtime-info))
  (import "elastos:bus/runtime@1.0.0" (instance $runtime
    (export "runtime-info" (type (eq $runtime-info)))
    (export "info" (func (result $runtime-info)))))
  (alias export $runtime "info" (func $info))
  ;; Every answer overwrites the one before it.
  (core module $room
    (memory (export "memory") 1)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) (i32.const 1024)))
  (core instance $room-i (instantiate $room))
  (alias core export $room-i "memory" (core memory $memory))
  (alias core export $room-i "realloc" (core func $realloc))
  (core func $info-l (canon lower (func $info)
    (memory $memory) (realloc $realloc) string-encoding=utf8))
  (core instance $host (export "info" (func $info-l)))
  (core module $guest
    (import "elastos:bus/runtime@1.0.0" "info" (func $info (param i32)))
    (func (export "run") (result i32)
      (loop $again
        (call $info (i32.const 16))
        (br $again))
      (i32.const 0)))
  (core instance $guest-i (instantiate $guest (with "elastos:bus/runtime@1.0.0" (instance $host))))
  (alias core export $guest-i "run" (core func $guest-run))
  (func $run (result (result (error $bus-error)))
    (canon lift (core func $guest-run) (memory $memory)))
  (instance $lifecycle (export "run" (func $run)))
  (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))
