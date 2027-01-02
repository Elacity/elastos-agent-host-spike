/* The part of <math.h> that WebAssembly does by itself, equal on every computer.
 * sin, exp, log and pow are not here. */
#ifndef ELASTOS_MATH_H
#define ELASTOS_MATH_H

#define INFINITY __builtin_inff()
#define NAN __builtin_nanf("")
#define isnan(x) ((x) != (x))
#define isinf(x) __builtin_isinf(x)
#define isfinite(x) __builtin_isfinite(x)
#define signbit(x) __builtin_signbit(x)

static inline double fabs(double x) { return __builtin_fabs(x); }
static inline double floor(double x) { return __builtin_floor(x); }
static inline double ceil(double x) { return __builtin_ceil(x); }
static inline double trunc(double x) { return __builtin_trunc(x); }
static inline double nearbyint(double x) { return __builtin_nearbyint(x); }
static inline double sqrt(double x) { return __builtin_sqrt(x); }
static inline double copysign(double x, double sign) { return __builtin_copysign(x, sign); }
static inline double fmin(double a, double b) { return a < b || b != b ? a : b; }
static inline double fmax(double a, double b) { return a > b || b != b ? a : b; }
/* Halves go away from zero, unlike nearbyint. */
static inline double round(double x)
{
    double whole = __builtin_trunc(x);
    return __builtin_fabs(x - whole) >= 0.5 ? whole + __builtin_copysign(1.0, x) : whole;
}

static inline float fabsf(float x) { return __builtin_fabsf(x); }
static inline float floorf(float x) { return __builtin_floorf(x); }
static inline float ceilf(float x) { return __builtin_ceilf(x); }
static inline float truncf(float x) { return __builtin_truncf(x); }
static inline float sqrtf(float x) { return __builtin_sqrtf(x); }

#endif
