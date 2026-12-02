/* Isolated credential and PAM probe. Build against the staged public SDK. */
#define _GNU_SOURCE
#include <assert.h>
#include <errno.h>
#include <inttypes.h>
#include <linux/sched.h>
#include <security/pam_appl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/wait.h>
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

static void verify_broker_fd(sd_bus *bus, const char *name, int expected) {
        sd_bus_message *reply = NULL;
        int found = 0, r;
        check(sd_bus_call_method(bus, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                                 "org.freedesktop.DBus", "GetConnectionCredentials", NULL, &reply,
                                 "s", name));
        assert(sd_bus_message_enter_container(reply, 'a', "{sv}") > 0);
        while ((r = sd_bus_message_enter_container(reply, 'e', "sv")) > 0) {
                const char *key;
                assert(sd_bus_message_read(reply, "s", &key) > 0);
                found |= strcmp(key, "ProcessFD") == 0;
                check(sd_bus_message_skip(reply, "v"));
                check(sd_bus_message_exit_container(reply));
        }
        check(r);
        assert(found == expected);
        sd_bus_message_unref(reply);
}

static void snapshot(pid_t pid, const char *name, int expect_broker_fd) {
        sd_bus *bus = NULL, *no_fds = NULL;
        sd_bus_creds *numeric, *by_fd, *broker, *fallback, *slice, *user_slice;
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
        if (expect_broker_fd)
                verify_broker_fd(bus, name, 1);
        check(sd_bus_get_name_creds(bus, name, LOGIN | SD_BUS_CREDS_AUGMENT, &broker));
        check(sd_bus_get_name_creds(bus, name, SD_BUS_CREDS_USER_SLICE | SD_BUS_CREDS_AUGMENT, &user_slice));
        assert(sd_bus_creds_get_mask(user_slice) == (SD_BUS_CREDS_PID | SD_BUS_CREDS_USER_SLICE));
        assert(sd_bus_creds_get_augmented_mask(user_slice) == SD_BUS_CREDS_USER_SLICE);
        assert(sd_bus_creds_get_user_slice(user_slice, &not_present) == -ENODATA);
        check(sd_bus_new(&no_fds));
        check(sd_bus_set_address(no_fds, getenv("DBUS_SYSTEM_BUS_ADDRESS")));
        check(sd_bus_set_bus_client(no_fds, 1));
        check(sd_bus_negotiate_fds(no_fds, 0));
        check(sd_bus_start(no_fds));
        verify_broker_fd(no_fds, name, 0);
        check(sd_bus_get_name_creds(no_fds, name, LOGIN | SD_BUS_CREDS_AUGMENT, &fallback));
        assert((sd_bus_creds_get_augmented_mask(fallback) & LOGIN) == LOGIN);
        assert((sd_bus_creds_get_augmented_mask(numeric) & LOGIN) == LOGIN);
        assert((sd_bus_creds_get_augmented_mask(by_fd) & LOGIN) == LOGIN);
        assert((sd_bus_creds_get_augmented_mask(broker) & LOGIN) == LOGIN);
        puts("captured");
        fflush(stdout);
        assert(getchar() == '\n');
        session_snapshot(numeric);
        session_snapshot(by_fd);
        session_snapshot(broker);
        session_snapshot(fallback);
        sd_bus_creds_unref(fallback);
        sd_bus_creds_unref(user_slice);
        sd_bus_unref(no_fds);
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
        (void)data;
        for (int i = 0; i < n; ++i) {
                if (m[i]->msg_style != PAM_TEXT_INFO && m[i]->msg_style != PAM_ERROR_MSG)
                        return PAM_CONV_ERR;
                fprintf(stderr, "%s\n", m[i]->msg);
        }
        *r = calloc(n, sizeof **r);
        return *r ? PAM_SUCCESS : PAM_BUF_ERR;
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
        } else if (strcmp(argv[1], "reuse") == 0) {
                // The Python runner requires an isolated PID namespace and cgroup.
                assert(argc == 3 && getenv("SGLOGIN_REUSE_FIXTURE"));
                pid_t wanted = atoi(argv[2]);
                assert(wanted > 1);
                struct clone_args args = {
                        .set_tid = (uintptr_t) &wanted,
                        .set_tid_size = 1,
                        .exit_signal = SIGCHLD,
                };
                long p = syscall(SYS_clone3, &args, sizeof args);
                if (p < 0) {
                        perror("clone3(set_tid)");
                        return 77;
                }
                if (p == 0) {
                        for (;;) pause();
                }
                assert(p == wanted);
                printf("%ld\n", p);
                fflush(stdout);
                int next = getchar();
                assert(kill(p, SIGKILL) == 0);
                assert(waitpid(p, NULL, 0) == p);
                assert(next == '\n');
        } else if (strcmp(argv[1], "snapshot") == 0) {
                assert(argc == 5);
                snapshot(atoi(argv[2]), argv[3], atoi(argv[4]));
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
        } else if (strcmp(argv[1], "default") == 0) {
                sd_bus *system = NULL, *user = NULL;
                int r = sd_bus_default_system(&system);
                check(r);
                r = sd_bus_default_user(&user);
                check(r);
                for (int c; (c = getchar()) != EOF;) {
                        if (c != '\n') continue;
                        const char *address = NULL;
                        check(sd_bus_get_address(SD_BUS_DEFAULT, &address));
                        puts(address);
                        fflush(stdout);
                }
                sd_bus_unref(user);
                sd_bus_unref(system);
        } else if (strcmp(argv[1], "pam") == 0) {
                pam_handle_t *pam = NULL;
                struct pam_conv conv = { conversation, NULL };
                assert(argc == 4 || argc == 5);
                assert(pam_start_confdir("fixture", argv[3], &conv, argv[2], &pam) == PAM_SUCCESS);
                if (argc == 5 && strcmp(argv[4], "greetd") == 0)
                        assert(pam_putenv(pam, "XDG_SESSION_CLASS=user") == PAM_SUCCESS);
                if (argc == 5 && strcmp(argv[4], "ssh") == 0)
                        assert(pam_set_item(pam, PAM_RHOST, "192.0.2.1") == PAM_SUCCESS);
                if (argc == 5 && strcmp(argv[4], "vt") == 0)
                        assert(pam_set_item(pam, PAM_TTY, "tty12") == PAM_SUCCESS);
                int result = pam_open_session(pam, 0);
                printf("%d\n", result);
                fflush(stdout);
                if (result == PAM_SUCCESS) {
                        if (argc == 5) {
                                const char *sid = pam_getenv(pam, "XDG_SESSION_ID");
                                const char *runtime = pam_getenv(pam, "XDG_RUNTIME_DIR");
                                printf("%s %s\n", sid ?: "none", runtime ?: "none");
                                fflush(stdout);
                                assert(getchar() == '\n');
                        }
                        assert(pam_close_session(pam, 0) == PAM_SUCCESS);
                }
                pam_end(pam, result);
        } else if (strcmp(argv[1], "count") == 0) {
                uint64_t usec;
                assert(sd_uid_get_login_time(getuid(), &usec) == -ENXIO);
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
