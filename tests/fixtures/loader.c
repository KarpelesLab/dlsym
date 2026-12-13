/* One unique global symbol, and an indirect function that resolves to null. */
int dlsym_fixture_value(void) { return 42; }

typedef void (*function)(void);
static function resolve_null(void) { return 0; }
void dlsym_fixture_null(void) __attribute__((ifunc("resolve_null")));
