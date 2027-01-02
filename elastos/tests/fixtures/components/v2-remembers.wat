;; An app that remembers what a person typed: it shows one text field, and the
;; label of that field is every text it was given so far, one after the other.
;; They lie only in this guest's memory, at 512. A guest that was started again
;; shows "g". The plain span lies at 160 and the block at 192.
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
  (import "elastos:ui/ui@0.2.0" (instance $ui
    (type $span-record (variant
      (case "plain" string) (case "strong" string)
      (case "emphasis" string) (case "code" string)))
    (export "span" (type $span (eq $span-record)))
    (type $spans (list $span))
    (type $heading (tuple u8 $spans))
    (type $rows (list $spans))
    (type $nested-list (tuple bool $rows))
    (type $image-record (record (field "grant" string) (field "alt" string)))
    (export "image" (type $image (eq $image-record)))
    (type $button-record (record (field "action" string) (field "label" $spans) (field "grant" (option string))))
    (export "button" (type $button (eq $button-record)))
    (type $selection-record (record (field "options" (list string)) (field "selected" string)))
    (export "selection" (type $selection (eq $selection-record)))
    (type $choice-state-record (variant (case "toggle" bool) (case "select" $selection)))
    (export "choice-state" (type $choice-state (eq $choice-state-record)))
    (type $choice-record (record (field "control" $button) (field "state" $choice-state)))
    (export "choice" (type $choice (eq $choice-record)))
    (type $nested-record (variant
      (case "heading" $heading) (case "paragraph" $spans) (case "code-block" string)
      (case "quote" $rows) (case "list" $nested-list) (case "rule") (case "image" $image) (case "button" $button) (case "composer" $button) (case "choice" $choice)))
    (export "nested" (type $nested (eq $nested-record)))
    (type $nested-blocks (list $nested))
    (type $item-record (variant (case "spans" $spans) (case "blocks" $nested-blocks)))
    (export "item" (type $item (eq $item-record)))
    (type $items (list $item))
    (type $block-list (tuple bool $items))
    (type $control-record (record (field "action" string) (field "grant" (option string))))
    (export "control" (type $control (eq $control-record)))
    (type $tab-record (record (field "label" $spans) (field "content" $spans) (field "selection" (option $control))))
    (export "tab" (type $tab (eq $tab-record)))
    (type $confirmation-record (record (field "opener" $button) (field "prompt" $spans)))
    (export "confirmation" (type $confirmation (eq $confirmation-record)))
    (type $table-record (record (field "headers" (list string)) (field "rows" (list (list string)))))
    (export "table" (type $table (eq $table-record)))
    (type $card-record (record (field "title" string) (field "body" string)))
    (export "card" (type $card (eq $card-record)))
    (type $badge-record (record (field "label" string) (field "state" string)))
    (export "status-badge" (type $badge (eq $badge-record)))
    (type $block-record (variant
      (case "heading" $heading) (case "paragraph" $spans) (case "code-block" string)
      (case "quote" $rows) (case "list" $block-list) (case "rule") (case "image" $image) (case "button" $button) (case "composer" $button)
      (case "tabs" (list $tab)) (case "modal-confirm" $confirmation) (case "choice" $choice)
      (case "table" $table) (case "card" $card) (case "status-badge" $badge)
      (case "file-picker-intent" $button) (case "media-surface" $image)))
    (export "block" (type $block (eq $block-record)))
    (type $document (list $block))
    (export "bus-error" (type $ui-error (eq $error)))
    (type $present-result (result (error $ui-error)))
    (type $present (func async (param "document" $document) (result $present-result)))
    (export "present" (func (type $present)))))
  (alias export $ui "present" (func $present-f))
  (type $events (stream $event))
  (type $reply (result (error $error)))
  (type $run (func async (param "events" $events) (result $reply)))
  (core module $shim
    (type $present-call (func (param i32 i32 i32) (result i32)))
    (type $read (func (param i32 i32 i32) (result i32)))
    (type $done (func (param i32 i32 i32 i32)))
    (type $new (func (result i32)))
    (type $join (func (param i32 i32)))
    (table (export "table") 5 funcref)
    (func (export "present") (type $present-call)
      local.get 0 local.get 1 local.get 2 i32.const 0 call_indirect (type $present-call))
    (func (export "read") (type $read)
      local.get 0 local.get 1 local.get 2 i32.const 1 call_indirect (type $read))
    (func (export "done") (type $done)
      local.get 0 local.get 1 local.get 2 local.get 3 i32.const 2 call_indirect (type $done))
    (func (export "new") (type $new)
      i32.const 3 call_indirect (type $new))
    (func (export "join") (type $join)
      local.get 0 local.get 1 i32.const 4 call_indirect (type $join)))
  (core instance $shim-i (instantiate $shim))
  (alias core export $shim-i "present" (core func $shim-present))
  (alias core export $shim-i "read" (core func $shim-read))
  (alias core export $shim-i "done" (core func $shim-done))
  (alias core export $shim-i "new" (core func $shim-new))
  (alias core export $shim-i "join" (core func $shim-join))
  (core instance $host
    (export "present" (func $shim-present)) (export "read" (func $shim-read))
    (export "done" (func $shim-done)) (export "new" (func $shim-new))
    (export "join" (func $shim-join)))
  (core module $guest
    (import "elastos:ui/ui@0.2.0" "present" (func $present (param i32 i32 i32) (result i32)))
    (import "elastos:ui/ui@0.2.0" "read" (func $read (param i32 i32 i32) (result i32)))
    (import "elastos:ui/ui@0.2.0" "done" (func $done (param i32 i32 i32 i32)))
    (import "elastos:ui/ui@0.2.0" "new" (func $new (result i32)))
    (import "elastos:ui/ui@0.2.0" "join" (func $join (param i32 i32)))
    (memory (export "memory") 1)
    (data (i32.const 128) "g")
    (data (i32.const 192) "\06\00\00\00\80\00\00\00\01\00\00\00\00\00\00\00\00\00\00\00")
    (global $heap (mut i32) (i32.const 1024))
    (global $events (mut i32) (i32.const 0))
    (global $set (mut i32) (i32.const 0))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $old i32)
      global.get $heap local.tee $old
      local.get 3 i32.add global.set $heap
      local.get $old)
    (func $park (param $handle i32) (result i32)
      local.get $handle global.get $set call $join
      global.get $set i32.const 4 i32.shl i32.const 2 i32.or)
    (func $finish (result i32)
      i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done
      i32.const 0)
    (data (i32.const 160) "\00\00\00\00\80\00\00\00\01")
    (data (i32.const 204) "\a0\00\00\00\01")
    (func $wait (result i32) global.get $set i32.const 4 i32.shl i32.const 2 i32.or)
    ;; The next event may be there at once. Then nothing tells of it later.
    (func $next (result i32) (local $code i32)
      global.get $events i32.const 8 i32.const 1 call $read local.set $code
      local.get $code i32.const -1 i32.eq if global.get $events call $park return end
      local.get $code call $heard)
    (func $show (result i32) (local $code i32)
      i32.const 192 i32.const 1 i32.const 256 call $present local.set $code
      local.get $code i32.const 15 i32.and i32.const 2 i32.eq if call $next return end
      local.get $code i32.const 4 i32.shr_u call $park)
    (func $remember (local $size i32)
      i32.const 168 i32.load local.set $size
      i32.const 164 i32.load i32.const 128 i32.eq if i32.const 0 local.set $size end
      i32.const 512 local.get $size i32.add
      i32.const 20 i32.load i32.const 24 i32.load memory.copy
      i32.const 164 i32.const 512 i32.store
      i32.const 168 local.get $size i32.const 24 i32.load i32.add i32.store)
    (func $heard (param $code i32) (result i32)
      local.get $code i32.const 4 i32.shr_u i32.eqz if call $finish return end
      i32.const 8 i32.load8_u i32.const 7 i32.eq if call $remember call $show return end
      i32.const 8 i32.load8_u i32.eqz if call $finish return end
      call $next)
    (func (export "run") (param i32) (result i32)
      local.get 0 global.set $events call $new global.set $set
      i32.const 192 i32.const 8 i32.store8
      call $show)
    ;; 1 is the call of present, and 2 there says that it returned. 2 is an event.
    (func (export "callback") (param i32 i32 i32) (result i32)
      local.get 0 i32.const 1 i32.eq if
        local.get 2 i32.const 2 i32.eq if call $next return end
        call $wait return
      end
      local.get 0 i32.const 2 i32.eq if local.get 2 call $heard return end
      call $wait))
  (core instance $guest-i (instantiate $guest (with "elastos:ui/ui@0.2.0" (instance $host))))
  (alias core export $guest-i "memory" (core memory $memory))
  (alias core export $guest-i "realloc" (core func $realloc))
  (core func $present (canon lower (func $present-f) (memory $memory) (realloc $realloc) string-encoding=utf8 async))
  (core func $read (canon stream.read $events (memory $memory) (realloc $realloc) async))
  (core func $done (canon task.return (result $reply) (memory $memory) string-encoding=utf8))
  (core func $new (canon waitable-set.new))
  (core func $join (canon waitable.join))
  (core module $fix
    (import "" "0" (func $present (param i32 i32 i32) (result i32)))
    (import "" "1" (func $read (param i32 i32 i32) (result i32)))
    (import "" "2" (func $done (param i32 i32 i32 i32)))
    (import "" "3" (func $new (result i32)))
    (import "" "4" (func $join (param i32 i32)))
    (import "" "$imports" (table 5 funcref))
    (elem (i32.const 0) func $present $read $done $new $join))
  (alias core export $shim-i "table" (core table $table))
  (core instance $fix-args
    (export "0" (func $present)) (export "1" (func $read))
    (export "2" (func $done)) (export "3" (func $new))
    (export "4" (func $join))
    (export "$imports" (table $table)))
  (core instance $fix-i (instantiate $fix (with "" (instance $fix-args))))
  (alias core export $guest-i "run" (core func $guest-run))
  (alias core export $guest-i "callback" (core func $guest-callback))
  (func $run (type $run) (canon lift (core func $guest-run) (memory $memory) async (callback $guest-callback)))
  (instance $lifecycle (export "run" (func $run)))
  (export "elastos:core/lifecycle@0.1.0" (instance $lifecycle)))
