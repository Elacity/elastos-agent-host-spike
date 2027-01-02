;; Bus v1 and a package of Bus v2 in one guest: refused (mixed_bus_versions).
(component
  (import "elastos:bus/runtime@1.0.0" (instance))
  (import "elastos:core/runtime@0.1.0" (instance)))
