// The referee's first source: a few functions and globals that make a compiler write every
// common relocation: calls, addresses of data in code, addresses of code and data in data,
// strings, and zeroed storage.

extern int scale(int value);
extern int shared_total;
extern const char *const names[];

int counter = 7;
int table[4] = {1, 2, 3, 4};
static int scratch[16];
short small_value = 3;
char flag;

static int add(int a, int b) {
    return a + b + counter;
}

__attribute__((noinline)) int sum(const int *values, int count) {
    int total = 0;
    for (int i = 0; i < count; i++) {
        total = add(total, values[i]);
    }
    return total;
}

__attribute__((noinline)) const char *name_of(int which) {
    switch (which) {
    case 0:
        return "zero";
    case 1:
        return "one";
    case 2:
        return "two";
    case 3:
        return "three";
    case 4:
        return "four";
    case 5:
        return "five";
    default:
        return names[which & 1];
    }
}

typedef int (*operation)(const int *, int);
static operation const operations[2] = {sum, 0};
int *const table_end = &table[3];
int *cursor = &scratch[5];

void start(void) {
    scratch[0] = operations[0](table, 4);
    scratch[1] = scale(scratch[0]) + small_value;
    *cursor = name_of(scratch[1])[0];
    shared_total += *table_end + flag;
    for (;;) {
    }
}
