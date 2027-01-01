// The referee's second source, which goes into an archive: what the first one names, and a
// function nothing names.

int shared_total = 100;
const char *const names[] = {"even", "odd"};
static int calls;

int scale(int value) {
    calls++;
    return value * 3 + shared_total;
}

int unused(int value) {
    return value - calls;
}
