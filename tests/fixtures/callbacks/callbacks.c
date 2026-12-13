#include "callbacks.h"
#include <stdlib.h>

int apply(mapper first, int (*second)(int), int value) {
    if (first) value = first(value);
    return second ? second(value) : value;
}

void notify(void (*fn)(int)) {
    if (fn) fn(21);
}

struct entry { int value; };
entry *entry_new(mapper init) {
    if (!init) return NULL;
    entry *ptr = malloc(sizeof(*ptr));
    if (ptr) ptr->value = init(10);
    return ptr;
}
int entry_map(const entry *ptr, mapper fn) {
    return fn ? fn(ptr->value) : ptr->value;
}
void entry_free(entry *ptr) { free(ptr); }
