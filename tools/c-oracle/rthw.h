#ifndef HOST_RTHW_H
#define HOST_RTHW_H
#include <stddef.h>
#include <stdatomic.h>
#define RT_HW_CACHE_INVALIDATE 0
#define RT_HW_CACHE_FLUSH 1
/* Host memory is coherent; these hooks are NOT hardware cache operations. */
static inline void rt_hw_cpu_dcache_ops(int op, void *base, size_t len) {
    (void)op; (void)base; (void)len;
    atomic_thread_fence(memory_order_seq_cst);
}
#endif
