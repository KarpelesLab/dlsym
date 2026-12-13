#ifdef _WIN32
#define API __declspec(dllexport)
#else
#define API
#endif

typedef int (*mapper)(int value);
typedef struct entry entry;
API int apply(mapper first, int (*second)(int), int value);
API void notify(void (*fn)(int));
API entry *entry_new(mapper init);
API int entry_map(const entry *ptr, mapper fn);
API void entry_free(entry *ptr);

/* Optional symbols absent from the fixture library. */
int missing_call(mapper fn);
int missing_name(mapper fn);
int missing_duplicate(mapper fn);
int missing_variadic(int (*fn)(int, ...));
