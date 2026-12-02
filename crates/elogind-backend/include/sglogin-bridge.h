/* SPDX-License-Identifier: GPL-3.0-only */
#pragma once

#include <stdint.h>
#include <sys/types.h>

/* Internal C/Rust bridge. Return negative errno. String and array outputs
 * are calloc/strdup allocations; caller takes ownership on success. */
int sglogin_pid_get_session(pid_t pid, char **out);
int sglogin_pidfd_get_session(int fd, char **out);
int sglogin_pid_get_owner_uid(pid_t pid, uid_t *out);
int sglogin_pidfd_get_owner_uid(int fd, uid_t *out);

int sglogin_uid_get_display(uid_t uid, char **out);
int sglogin_uid_get_state(uid_t uid, char **out);
int sglogin_uid_get_sessions(uid_t uid, int active, char ***out);
int sglogin_uid_get_seats(uid_t uid, int active, char ***out);
int sglogin_uid_is_on_seat(uid_t uid, int active, const char *seat);

int sglogin_session_is_active(const char *sid);
int sglogin_session_is_remote(const char *sid);
int sglogin_session_get_state(const char *sid, char **out);
int sglogin_session_get_uid(const char *sid, uid_t *out);
int sglogin_session_get_username(const char *sid, char **out);
int sglogin_session_get_seat(const char *sid, char **out);
int sglogin_session_get_start_time(const char *sid, uint64_t *out);
int sglogin_session_get_vt(const char *sid, unsigned *out);
int sglogin_session_get_leader(const char *sid, pid_t *out);
int sglogin_session_get_tty(const char *sid, char **out);
int sglogin_session_get_service(const char *sid, char **out);
int sglogin_session_get_type(const char *sid, char **out);
int sglogin_session_get_class(const char *sid, char **out);
int sglogin_session_get_desktop(const char *sid, char **out);
int sglogin_session_get_display(const char *sid, char **out);
int sglogin_session_get_remote_user(const char *sid, char **out);
int sglogin_session_get_remote_host(const char *sid, char **out);

int sglogin_seat_get_active(const char *seat, char **sid, uid_t *uid);
int sglogin_seat_get_sessions(const char *seat, char ***sids, uid_t **uids, unsigned *n);
int sglogin_seat_can_tty(const char *seat);
int sglogin_seat_can_graphical(const char *seat);
int sglogin_get_seats(char ***out);
int sglogin_get_sessions(char ***out);
int sglogin_get_uids(uid_t **out);

int sglogin_cgroup_session(const char *path, char **out);
int sglogin_cgroup_owner(const char *path, uid_t *out);

int sglogin_login_monitor_new(const char *category, void **out);
void *sglogin_login_monitor_unref(void *monitor);
int sglogin_login_monitor_flush(void *monitor);
int sglogin_login_monitor_get_fd(void *monitor);
