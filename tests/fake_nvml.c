// Fake libnvidia-ml.so.1 for tests: fixed readings, offsets kept in $FAKE/nv.core and nv.mem, sets logged to $FAKE/log.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static char *path(const char *n) { static char b[4096]; snprintf(b, sizeof b, "%s/%s", getenv("FAKE"), n); return b; }
static int get(const char *n, int *v) { FILE *f = fopen(path(n), "r"); *v = 0; if (f) { fscanf(f, "%d", v); fclose(f); } return 0; }
static int set(const char *n, int v) {
  FILE *f = fopen(path("log"), "a"); fprintf(f, "nvml set %s %d\n", n, v); fclose(f);
  if (getenv("FAKE_NVML_REFUSE")) return 3;
  if (getenv("FAKE_NVML_KEEP")) return 0;
  f = fopen(path(n), "w"); fprintf(f, "%d", v); fclose(f); return 0;
}
int nvmlInit_v2(void) { return getenv("FAKE_NVML_NODRIVER") ? 9 : 0; }
const char *nvmlErrorString(int rc) { return rc == 3 ? "Not Supported" : "Driver Not Loaded"; }
int nvmlDeviceGetHandleByIndex_v2(unsigned i, void **d) { *d = (void *)0x7f0012345678; return i; }
int nvmlDeviceGetTemperature(void *d, unsigned k, unsigned *v) { *v = 61; return d != (void *)0x7f0012345678; }
int nvmlDeviceGetTemperatureThreshold(void *d, unsigned k, unsigned *v) { *v = 75; return k != 7; }
int nvmlDeviceGetClockInfo(void *d, unsigned k, unsigned *v) { *v = k ? 3504 : 1531; return 0; }
int nvmlDeviceGetUtilizationRates(void *d, unsigned *v) { v[0] = 35; v[1] = 9; return 0; }
int nvmlDeviceGetMemoryInfo(void *d, unsigned long long *v) { v[0] = 2048ull << 20; v[1] = 0; v[2] = 291ull << 20; return 0; }
int nvmlDeviceGetCurrentClocksThrottleReasons(void *d, unsigned long long *v) { *v = 0x24; return 0; }
int nvmlDeviceGetGpcClkVfOffset(void *d, int *v) { return get("nv.core", v); }
int nvmlDeviceGetMemClkVfOffset(void *d, int *v) { return get("nv.mem", v); }
int nvmlDeviceSetGpcClkVfOffset(void *d, int v) { return set("nv.core", v); }
int nvmlDeviceSetMemClkVfOffset(void *d, int v) { return set("nv.mem", v); }
