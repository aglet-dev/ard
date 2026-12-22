/*
 * A small key/value store with a line based command language.
 *
 *   set name value    get name    del name    list    stats
 */

#include <ctype.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define STORE_VERSION "1.4"
#define LINE_MAX_LEN 256 /* with the final zero */
#define MIN(a, b) ((a) < (b) ? (a) : (b))

/* Number of elements of a real array. */
#define COUNT_OF(array) (sizeof(array) / sizeof((array)[0]))

#ifndef ARENA_BLOCK
#define ARENA_BLOCK 4096u
#endif

#if defined(__GNUC__) || defined(__clang__)
#define PRINTF_LIKE(fmt, args) __attribute__((format(printf, fmt, args)))
#define NORETURN __attribute__((noreturn))
#else
#define PRINTF_LIKE(fmt, args)
#define NORETURN
#endif

// Leaves the current function with an error.
// The braces are balanced, the semicolon is up to the caller.
#define FAIL_IF(condition, code) \
    do {                         \
        if (condition) {         \
            return (code);       \
        }                        \
    } while (0)

#define STORE_TRACING

typedef unsigned char byte;
typedef uint32_t hash_t; // result of hash_text
/* Compares two keys like strcmp. */
typedef int (*compare_fn)(const void *left, const void *right);
typedef char name_buffer[32];

typedef enum {
    STATUS_OK,
    STATUS_MISSING,
    STATUS_FULL, /* no memory } */
    STATUS_SYNTAX,
} status_t;

/* Kind of a stored value. */
typedef enum value_kind {
    VALUE_NUMBER,
    VALUE_TEXT,
} value_kind;

struct store;
struct arena;

typedef struct arena arena_t;

typedef struct block {
    struct block *next;
    size_t used;
    size_t size;
    byte data[];
} block_t;

/* Memory that is released in one go. */
struct arena {
    block_t *first;
    size_t total;
};

typedef struct {
    value_kind kind;
    union {
        long number;
        const char *text;
    } as;
} value_t;

// A growing piece of text.
//
// `data` always ends with a zero.
struct buffer {
    char *data;
    size_t length, capacity;
};

union word {
    uint32_t number;
    byte bytes[4];
};

/* Open addressing, the number of slots is a power of two. */
struct table {
    struct slot {
        const char *key; // NULL when free
        hash_t hash;
        value_t value;
    } *slots;
    enum order {
        ORDER_NONE,
        ORDER_KEYS,
    } order; // set by every change
    size_t count;
    size_t mask;
};

struct store {
    arena_t arena;
    struct table table;
    unsigned long reads, writes;
};

enum exit_code { EXIT_GOOD = 0, EXIT_USAGE = 64 };

static void *arena_alloc(arena_t *arena, size_t size); /* zeroed memory */
static char *arena_text(arena_t *arena, const char *text, size_t length);
static void arena_free(arena_t *arena);

/* Appends formatted text to a buffer. */
static status_t buffer_add(
    struct buffer *buffer,
    const char *format,
    ...
);

static void die(const char *format, ...);
static hash_t hash_text(const char *text);
static struct slot *table_find(const struct table *table, const char *key);
static status_t table_grow(struct table *table);

// Detached from the prototypes below.

status_t store_set(struct store *store, const char *key, value_t value);
const value_t *store_get(struct store *store, const char *key);
int store_remove(struct store *store, const char *key);

static int verbose = 0; /* 0: errors only,
                           1: every command */
static unsigned long line_number;

/* Called for each fatal error, may be NULL. */
static void (*on_fatal)(const char *message);
static compare_fn compare_keys = (compare_fn)strcmp;
static int (*const classify[])(int) = {
    isalpha,
    isdigit,
    isspace,
};

static const char *const status_names[] = {
    [STATUS_OK] = "ok",
    [STATUS_MISSING] = "missing",
    [STATUS_FULL] = "out of memory {",
    [STATUS_SYNTAX] = "syntax error — see “help”",
};

static struct {
    unsigned lookups;
    unsigned probes;
} counters;

static struct limits {
    size_t keys;
    size_t text;
} allowed = {
    .keys = 1u << 16,
    .text = LINE_MAX_LEN,
};

static struct settings {
    const char *prompt;
    int echo;
} defaults = { "> ", 0 };

_Static_assert(sizeof(union word) == 4, "word has to be 4 bytes; {");

/* ---- memory ------------------------------------------------ */

static void *arena_alloc(arena_t *arena, size_t size)
{
    const size_t align = _Alignof(max_align_t);
    size = (size + align - 1) / align * align;

    block_t *block = arena->first;
    if (block == NULL || block->size - block->used < size) {
        size_t capacity = size > ARENA_BLOCK ? size : ARENA_BLOCK;
        block = calloc(1, sizeof *block + capacity);
        if (block == NULL) {
            return NULL;
        }
        block->size = capacity;
        block->next = arena->first;
        arena->first = block;
    }

    void *result = block->data + block->used;
    block->used += size;
    arena->total += size;
    return result;
}

/* Copies text into the arena. */
static char *arena_text(arena_t *arena, const char *text, size_t length)
{
    char *copy = arena_alloc(arena, length + 1);
    if (copy != NULL) {
        memcpy(copy, text, length);
        copy[length] = '\0';
    }
    return copy;
}

static void arena_free(arena_t *arena)
{
    for (block_t *block = arena->first, *next; block != NULL; block = next) {
        next = block->next;
        free(block);
    }
    arena->first = NULL;
    arena->total = 0;
}

/* ---- text -------------------------------------------------- */
static status_t buffer_add(struct buffer *buffer, const char *format, ...)
{
    va_list args;

    va_start(args, format);
    int needed = vsnprintf(NULL, 0, format, args);
    va_end(args);
    FAIL_IF(needed < 0, STATUS_SYNTAX);

    size_t wanted = buffer->length + (size_t)needed + 1;
    if (wanted > buffer->capacity) {
        size_t capacity = buffer->capacity ? buffer->capacity : 64;
        while (capacity < wanted) {
            capacity *= 2;
        }
        char *data = realloc(buffer->data, capacity);
        FAIL_IF(data == NULL, STATUS_FULL);
        buffer->data = data;
        buffer->capacity = capacity;
    }

    va_start(args, format);
    vsnprintf(buffer->data + buffer->length, (size_t)needed + 1, format, args);
    va_end(args);
    buffer->length += (size_t)needed;
    return STATUS_OK;
}

static void buffer_free(struct buffer *buffer) { free(buffer->data); }

/*
 * Prints a message and leaves the program.
 */
__attribute__((noreturn))
static void
die(const char *format, ...)
{
    char message[LINE_MAX_LEN];
    va_list args;

    va_start(args, format);
    vsnprintf(message, sizeof message, format, args);
    va_end(args);
    if (on_fatal != NULL) {
        on_fatal(message);
    }
    fprintf(stderr, "fatal: %s\n", message);
    exit(EXIT_FAILURE);
}

#ifdef STORE_TRACING
/* Writes one line per event when `verbose` is set. */
static void trace(const char *event, const char *detail)
{
    if (verbose) {
        fprintf(stderr, "[%lu] %s %s\n", line_number, event, detail);
    }
}
#define TRACE(event, detail) trace((event), (detail))
#else
#define TRACE(event, detail) ((void)0)
#endif /* STORE_TRACING */

#ifdef STORE_SMALL_HASH
static hash_t hash_text(const char *text)
{
    hash_t hash = 0;
    while (*text) hash = hash * 31 + (byte)*text++;
    return hash;
}
#else
// FNV-1a, good enough for short keys.
static hash_t hash_text(const char *text)
{
    hash_t hash = 2166136261u;
    for (; *text != '\0'; text++) {
        hash ^= (byte)*text;
        hash *= 16777619u;
    }
    return hash;
}
#endif

/* ---- table ------------------------------------------------- */

/* Finds the slot of a key, or the free slot where it belongs. */
static struct slot *table_find(const struct table *table, const char *key)
{
    hash_t hash = hash_text(key);
    size_t index = hash & table->mask;

    counters.lookups++;
    for (;;) {
        struct slot *slot = &table->slots[index];
        counters.probes++;
        if (slot->key == NULL) {
            return slot;
        }
        if (slot->hash == hash && strcmp(slot->key, key) == 0) {
            return slot;
        }
        index = (index + 1) & table->mask;
    }
}

static status_t table_grow(struct table *table)
{
    struct table bigger = *table;
    size_t size = table->slots ? (table->mask + 1) * 2 : 8;

    bigger.slots = calloc(size, sizeof *bigger.slots);
    FAIL_IF(bigger.slots == NULL, STATUS_FULL);
    bigger.mask = size - 1;
    bigger.order = ORDER_NONE;
    for (size_t i = 0; table->slots && i <= table->mask; i++) {
        const struct slot *old = &table->slots[i];
        if (old->key != NULL) {
            *table_find(&bigger, old->key) = *old;
        }
    }
    free(table->slots);
    *table = bigger;
    return STATUS_OK;
}

static int descending(const void *left, const void *right)
{
    return -strcmp(*(const char *const *)left, *(const char *const *)right);
}

static int ascending(const void *left, const void *right)
{
    return compare_keys(*(const char *const *)left, *(const char *const *)right);
}

/* Gives the function that sorts the keys. */
static int (*pick_order(int reverse))(const void *, const void *)
{
    return reverse ? descending : ascending;
}

/* Collects the keys; the caller frees the array. */
static const char **table_keys(const struct table *table, int reverse)
{
    const char **keys = malloc((table->count + 1) * sizeof *keys);
    size_t used = 0;

    if (keys == NULL) {
        return NULL;
    }
    for (size_t i = 0; table->slots && i <= table->mask; i++) {
        if (table->slots[i].key != NULL) {
            keys[used++] = table->slots[i].key;
        }
    }
    qsort(keys, used, sizeof *keys, pick_order(reverse));
    keys[used] = NULL;
    return keys;
}

/* ---- store ------------------------------------------------- */

status_t store_set(struct store *store, const char *key, value_t value)
{
    struct table *table = &store->table;

    if (table->slots == NULL || (table->count + 1) * 4 > (table->mask + 1) * 3) {
        status_t status = table_grow(table);
        FAIL_IF(status != STATUS_OK, status);
    }
    struct slot *slot = table_find(table, key);
    if (slot->key == NULL) {
        FAIL_IF(table->count >= allowed.keys, STATUS_FULL);
        slot->key = arena_text(&store->arena, key, strlen(key));
        FAIL_IF(slot->key == NULL, STATUS_FULL);
        slot->hash = hash_text(key);
        table->count++;
    }
    if (value.kind == VALUE_TEXT) {
        size_t length = MIN(strlen(value.as.text), allowed.text);
        value.as.text = arena_text(&store->arena, value.as.text, length);
        FAIL_IF(value.as.text == NULL, STATUS_FULL);
    }
    slot->value = value;
    store->writes++;
    return STATUS_OK;
}

// The result is valid until the next change.
const value_t *
store_get(
    struct store *store,
    const char *key
)
{
    store->reads++;
    if (store->table.slots == NULL) {
        return NULL;
    }
    const struct slot *slot = table_find(&store->table, key);
    return slot->key ? &slot->value : NULL;
}

/* Removes a key and closes the gap behind it. */
int store_remove(struct store *store, const char *key)
{
    struct table *table = &store->table;
    struct slot *slot = table->slots ? table_find(table, key) : NULL;

    if (slot == NULL || slot->key == NULL) {
        return 0;
    }
    slot->key = NULL;
    table->count--;

    size_t index = (size_t)(slot - table->slots);
    for (;;) {
        index = (index + 1) & table->mask;
        struct slot moved = table->slots[index];
        if (moved.key == NULL) {
            break;
        }
        table->slots[index].key = NULL;
        *table_find(table, moved.key) = moved;
    }
    store->writes++;
    return 1;
}

/* ---- commands ---------------------------------------------- */

/* One parsed input line. */
typedef struct {
    int count;
    char *words[4];
} request_t;

typedef status_t (*command_fn)(
    struct store *store,
    const request_t *request,
    struct buffer *out
);

static status_t run_set(struct store *store, const request_t *request, struct buffer *out)
{
    char *end = NULL;
    value_t value = { .kind = VALUE_NUMBER };

    (void)out;
    FAIL_IF(request->count != 3, STATUS_SYNTAX);
    value.as.number = strtol(request->words[2], &end, 0);
    if (end == request->words[2] || *end != '\0') {
        value.kind = VALUE_TEXT;
        value.as.text = request->words[2];
    }
    return store_set(store, request->words[1], value);
}

static status_t run_get(struct store *store, const request_t *request, struct buffer *out)
{
    FAIL_IF(request->count != 2, STATUS_SYNTAX);
    const value_t *value = store_get(store, request->words[1]);
    FAIL_IF(value == NULL, STATUS_MISSING);
    switch (value->kind) {
    case VALUE_NUMBER:
        return buffer_add(out, "%ld\n", value->as.number);
    case VALUE_TEXT:
        return buffer_add(out, "\"%s\"\n", value->as.text);
    }
    return STATUS_SYNTAX;
}

static status_t run_delete(struct store *store, const request_t *request, struct buffer *out)
{
    (void)out;
    FAIL_IF(request->count != 2, STATUS_SYNTAX);
    return store_remove(store, request->words[1]) ? STATUS_OK : STATUS_MISSING;
}

static status_t run_list(struct store *store, const request_t *request, struct buffer *out)
{
    int reverse = request->count > 1 && strcmp(request->words[1], "-r") == 0;
    const char **keys = table_keys(&store->table, reverse);

    FAIL_IF(keys == NULL, STATUS_FULL);
    for (const char **key = keys; *key != NULL; key++) {
        buffer_add(out, "%s\n", *key);
    }
    free(keys);
    return STATUS_OK;
}

static status_t run_stats(struct store *store, const request_t *request, struct buffer *out)
{
    /* One row of the report. */
    struct row {
        const char *label;
        unsigned long number;
    };
    const struct row rows[] = {
        { "keys", (unsigned long)store->table.count },
        { "reads", store->reads },
        { "writes", store->writes },
        { "bytes", (unsigned long)store->arena.total },
        { "probes", counters.probes },
    };

    (void)request;
    for (size_t i = 0; i < COUNT_OF(rows); i++) {
        buffer_add(out, "%-8s %lu\n", rows[i].label, rows[i].number);
    }
    return STATUS_OK;
}

static const struct command {
    name_buffer name;
    command_fn run;
} commands[] = {
    { "set", run_set },
    { "get", run_get },
    { "del", run_delete },
    { "list", run_list },
    { "stats", run_stats },
};

/* Splits a line in place; words may be quoted with '"'. */
static status_t split(char *line, request_t *request)
{
    char *at = line;

    request->count = 0;
    while (*at != '\0' && *at != '#') {
        if (classify[2]((byte)*at)) {
            *at++ = '\0';
            continue;
        }
        FAIL_IF(request->count == (int)COUNT_OF(request->words), STATUS_SYNTAX);
        char stop = ' ';
        if (*at == '"') {
            stop = *at++;
        }
        request->words[request->count++] = at;
        while (*at != '\0' && *at != stop && *at != '\n') {
            at++;
        }
        FAIL_IF(stop == '"' && *at != stop, STATUS_SYNTAX);
        if (*at != '\0') {
            *at++ = '\0';
        }
    }
    *at = '\0';
    return STATUS_OK;
}

static status_t execute(struct store *store, char *line, struct buffer *out)
{
    request_t request;
    status_t status = split(line, &request);

    FAIL_IF(status != STATUS_OK, status);
    FAIL_IF(request.count == 0, STATUS_OK);
    TRACE("command", request.words[0]);
    for (size_t i = 0; i < COUNT_OF(commands); i++) {
        if (strcmp(commands[i].name, request.words[0]) == 0) {
            return commands[i].run(store, &request, out);
        }
    }
    return STATUS_SYNTAX;
}

#if defined(STORE_DEMO) && !defined(STORE_LIBRARY)
static const char *const demo[] = { "set größe 12", "list", "get größe" };

int main(void)
{
    struct store store = { 0 };
    struct buffer out = { 0 };
    for (size_t i = 0; i < COUNT_OF(demo); i++) {
        char line[LINE_MAX_LEN];
        snprintf(line, sizeof line, "%s", demo[i]);
        execute(&store, line, &out);
    }
    fputs(out.data, stdout);
    return EXIT_GOOD;
}
#elif !defined(STORE_LIBRARY)
int main(int argc, char **argv)
{
    struct store store = { 0 };
    char line[LINE_MAX_LEN];

    if (argc > 2) {
        die("usage: %s [-v]", argv[0]);
    }
    verbose = argc == 2 && strcmp(argv[1], "-v") == 0;
    while (fputs(defaults.prompt, stderr), fgets(line, sizeof line, stdin)) {
        struct buffer out = { 0 };
        line_number++;
        status_t status = execute(&store, line, &out);
        if (status != STATUS_OK) {
            printf("line %lu: %s\n", line_number, status_names[status]);
        } else if (out.length > 0) {
            fputs(out.data, stdout);
        }
        buffer_free(&out);
    }
    free(store.table.slots);
    arena_free(&store.arena);
    return EXIT_GOOD;
}
#endif
