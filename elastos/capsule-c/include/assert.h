/* A false assertion stops the program where it stands. */
#undef assert
#ifdef NDEBUG
#define assert(is) ((void)0)
#else
#define assert(is) ((is) ? (void)0 : __builtin_trap())
#endif
