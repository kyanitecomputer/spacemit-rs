/* Original host conformance harness for the pinned, unmodified vendor library.
 * Host RT/cache shim does not establish silicon coherency or platform behavior.
 */
#include <librpmi.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static unsigned char shared[16384];
static void print_bytes(const unsigned char *bytes, size_t size) {
    for (size_t i = 0; i < size; ++i) printf("%02x", bytes[i]);
}
int main(void) {
    struct rpmi_shmem *memory = rpmi_shmem_create("fixture", (unsigned long)shared,
        sizeof(shared), &rpmi_shmem_simple_ops, NULL);
    if (!memory) return 1;
    struct rpmi_transport *transport = rpmi_transport_shmem_create("fixture", 256,
        4096, 4096, memory);
    if (!transport) return 2;
    struct rpmi_context *context = rpmi_context_create("fixture", transport, 2,
        RPMI_PRIVILEGE_M_MODE, 0, NULL);
    if (!context) return 3;
    unsigned char request[256], response[256];
    for (unsigned service = 1; service <= 7; ++service) {
        memset(request, 0, sizeof(request)); memset(response, 0, sizeof(response));
        struct rpmi_message *req = (struct rpmi_message *)request;
        struct rpmi_message *ack = (struct rpmi_message *)response;
        req->header.servicegroup_id = 1;
        req->header.service_id = service;
        req->header.token = 0xa501 + service;
        if (service == 1 || service == 6) {
            req->header.datalen = 4;
            rpmi_uint32_t group = 1; memcpy(req->data, &group, 4);
        }
        if (rpmi_transport_enqueue(transport, RPMI_QUEUE_A2P_REQ, req)) return 4;
        rpmi_context_process_a2p_request(context);
        if (rpmi_transport_dequeue(transport, RPMI_QUEUE_P2A_ACK, ack)) return 5;
        printf("{\"service\":%u,\"request\":\"", service);
        print_bytes(request, 8 + req->header.datalen);
        printf("\",\"response\":\""); print_bytes(response, 8 + ack->header.datalen);
        printf("\"}\n");
    }
    rpmi_context_destroy(context);
    rpmi_transport_shmem_destroy(transport); rpmi_shmem_destroy(memory);
    return 0;
}
