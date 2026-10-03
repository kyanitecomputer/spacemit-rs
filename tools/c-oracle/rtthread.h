/* Host-only environment for the unmodified vendor librpmi conformance tests.
 * No device behavior, multicore coherency, or RT-Thread scheduling is emulated.
 */
#ifndef HOST_RTTHREAD_H
#define HOST_RTTHREAD_H
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <pthread.h>
typedef int32_t rt_int32_t;
#define rt_snprintf snprintf
#define RT_IPC_FLAG_FIFO 0
#define RT_WAITING_FOREVER (-1)
static inline void *rt_mutex_create(const char *name, int flag) {
    (void)name; (void)flag;
    pthread_mutex_t *mutex = malloc(sizeof(*mutex));
    if (!mutex || pthread_mutex_init(mutex, NULL)) { free(mutex); return NULL; }
    return mutex;
}
static inline int rt_mutex_delete(void *mutex) {
    if (!mutex) return 0;
    int result = pthread_mutex_destroy(mutex); free(mutex); return result;
}
static inline int rt_mutex_take(void *mutex, int timeout) {
    (void)timeout; return mutex ? pthread_mutex_lock(mutex) : 0;
}
static inline int rt_mutex_release(void *mutex) {
    return mutex ? pthread_mutex_unlock(mutex) : 0;
}
#endif
