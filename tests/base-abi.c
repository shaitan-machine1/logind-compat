/* Isolated credential and PAM probe. Build against the staged public SDK. */
#define _GNU_SOURCE
#include <assert.h>
#include <errno.h>
#include <inttypes.h>
#include <security/pam_appl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>
#include <systemd/sd-bus.h>
#include <systemd/sd-login.h>

#define LOGIN (SD_BUS_CREDS_SESSION | SD_BUS_CREDS_OWNER_UID)
static const char sid[] = "0123456789abcdef0123456789abcdef";

static void check(int result) {
        if (result < 0) {
                fprintf(stderr, "unexpected errno %d: %s\n", -result, strerror(-result));
                exit(1);
        }
}

static void session_snapshot(sd_bus_creds *creds) {
        const char *session = NULL, *slice = NULL;
        uid_t owner;
        assert((sd_bus_creds_get_mask(creds) & LOGIN) == LOGIN);
        check(sd_bus_creds_get_session(creds, &session));
        assert(strcmp(session, sid) == 0);
        check(sd_bus_creds_get_slice(creds, &slice));
        assert(slice == session);
        check(sd_bus_creds_get_user_slice(creds, &slice));
        assert(slice == session);
        check(sd_bus_creds_get_owner_uid(creds, &owner));
        assert(owner == 1000);
}

static void snapshot(pid_t pid, const char *name) {
        sd_bus *bus = NULL;
        sd_bus_creds *numeric, *by_fd, *broker, *slice;
        int fd = syscall(SYS_pidfd_open, pid, 0);
        assert(fd >= 0);
        check(sd_bus_creds_new_from_pid(&numeric, pid, LOGIN));
        check(sd_bus_creds_new_from_pidfd(&by_fd, fd, LOGIN));
        assert(close(fd) == 0); /* borrowed, not consumed */
        check(sd_bus_creds_new_from_pid(&slice, pid, SD_BUS_CREDS_SLICE));
        const char *not_present = NULL;
        assert(sd_bus_creds_get_slice(slice, &not_present) == -ENODATA);
        assert(!(sd_bus_creds_get_mask(slice) & SD_BUS_CREDS_SESSION));
        assert(sd_bus_creds_get_augmented_mask(slice) & SD_BUS_CREDS_SLICE);
        check(sd_bus_open_system(&bus));
        check(sd_bus_get_name_creds(bus, name, LOGIN | SD_BUS_CREDS_AUGMENT, &broker));
        assert((sd_bus_creds_get_augmented_mask(numeric) & LOGIN) == LOGIN);
        assert((sd_bus_creds_get_augmented_mask(by_fd) & LOGIN) == LOGIN);
        assert((sd_bus_creds_get_augmented_mask(broker) & LOGIN) == LOGIN);
        puts("captured");
        fflush(stdout);
        assert(getchar() == '\n');
        session_snapshot(numeric);
        session_snapshot(by_fd);
        session_snapshot(broker);
        sd_bus_creds_unref(numeric);
        sd_bus_creds_unref(by_fd);
        sd_bus_creds_unref(broker);
        sd_bus_creds_unref(slice);
        sd_bus_unref(bus);
}

static void unavailable(pid_t pid, int expected, int has_owner) {
        sd_bus_creds *creds;
        uid_t owner;
        const char *session;
        check(sd_bus_creds_new_from_pid(&creds, pid, LOGIN));
        assert((sd_bus_creds_get_mask(creds) & LOGIN) == LOGIN);
        assert((sd_bus_creds_get_augmented_mask(creds) & LOGIN) == LOGIN);
        assert(sd_bus_creds_get_session(creds, &session) == -expected);
        if (has_owner) {
                check(sd_bus_creds_get_owner_uid(creds, &owner));
                assert(owner == 1000);
        } else
                assert(sd_bus_creds_get_owner_uid(creds, &owner) == -ENXIO);
        sd_bus_creds_unref(creds);
}

static int conversation(int n, const struct pam_message **m, struct pam_response **r, void *data) {
        (void)n; (void)m; (void)data;
        *r = NULL;
        return PAM_CONV_ERR;
}

int main(int argc, char **argv) {
        assert(argc >= 2);
        if (strcmp(argv[1], "hold") == 0) {
                sd_bus *bus = NULL;
                const char *name;
                check(sd_bus_open_system(&bus));
                check(sd_bus_get_unique_name(bus, &name));
                puts(name);
                fflush(stdout);
                assert(getchar() == EOF);
                sd_bus_unref(bus);
        } else if (strcmp(argv[1], "snapshot") == 0) {
                assert(argc == 4);
                snapshot(atoi(argv[2]), argv[3]);
        } else if (strcmp(argv[1], "unavailable") == 0) {
                assert(argc == 5);
                unavailable(atoi(argv[2]), atoi(argv[3]), atoi(argv[4]));
        } else if (strcmp(argv[1], "bus") == 0) {
                sd_bus *bus = NULL;
                int r = argc == 3 ? sd_bus_open_system(&bus) : sd_bus_open(&bus);
                if (r < 0) {
                        printf("errno %d\n", -r);
                        return 0;
                }
                const char *address;
                check(sd_bus_get_address(bus, &address));
                puts(address);
                sd_bus_unref(bus);
        } else if (strcmp(argv[1], "pam") == 0) {
                pam_handle_t *pam = NULL;
                struct pam_conv conv = { conversation, NULL };
                assert(argc == 4);
                assert(pam_start_confdir("fixture", argv[3], &conv, argv[2], &pam) == PAM_SUCCESS);
                int result = pam_open_session(pam, 0);
                printf("%d\n", result);
                if (result == PAM_SUCCESS)
                        assert(pam_close_session(pam, 0) == PAM_SUCCESS);
                pam_end(pam, result);
        } else if (strcmp(argv[1], "count") == 0) {
                uint64_t usec;
                assert(sd_uid_get_login_time(getuid(), &usec) == -ENODATA);
                printf("%d\n", sd_uid_get_seats(getuid(), 0, NULL));
        } else if (strcmp(argv[1], "policy") == 0) {
                // Operate on one connection across policy reloads. Commands
                // request the test name and immediately release it on success.
                sd_bus *bus = NULL;
                check(sd_bus_open_system(&bus));
                const char *name;
                check(sd_bus_get_unique_name(bus, &name));
                puts("ready");
                fflush(stdout);
                for (int c; (c = getchar()) != EOF;) {
                        if (c != '\n') continue;
                        int r = sd_bus_request_name(bus, "org.SGLogin.Fixture.Console", 0);
                        if (r >= 0) check(sd_bus_release_name(bus, "org.SGLogin.Fixture.Console"));
                        puts(r >= 0 ? "allowed" : "denied");
                        fflush(stdout);
                }
                sd_bus_unref(bus);
        } else {
                assert(0);
        }
        return 0;
}
