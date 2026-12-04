/* Печатает окна из ext_foreign_toplevel_list_v1: "<identifier>\t<app_id>\t<title>". Стенд C10. */
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <wayland-client.h>
#include "ext-foreign-toplevel-list-v1-client-protocol.h"

struct tl { char id[64], app[128], title[256]; struct tl *next; };
static struct tl *head;
static void h_closed(void *d, struct ext_foreign_toplevel_handle_v1 *h) {}
static void h_done(void *d, struct ext_foreign_toplevel_handle_v1 *h) {}
static void h_title(void *d, struct ext_foreign_toplevel_handle_v1 *h, const char *t) { snprintf(((struct tl*)d)->title, 256, "%s", t); }
static void h_app(void *d, struct ext_foreign_toplevel_handle_v1 *h, const char *t) { snprintf(((struct tl*)d)->app, 128, "%s", t); }
static void h_id(void *d, struct ext_foreign_toplevel_handle_v1 *h, const char *t) { snprintf(((struct tl*)d)->id, 64, "%s", t); }
static const struct ext_foreign_toplevel_handle_v1_listener hl = { h_closed, h_done, h_title, h_app, h_id };
static void l_toplevel(void *d, struct ext_foreign_toplevel_list_v1 *l, struct ext_foreign_toplevel_handle_v1 *h) {
  struct tl *t = calloc(1, sizeof *t); t->next = head; head = t;
  ext_foreign_toplevel_handle_v1_add_listener(h, &hl, t);
}
static void l_finished(void *d, struct ext_foreign_toplevel_list_v1 *l) {}
static const struct ext_foreign_toplevel_list_v1_listener ll = { l_toplevel, l_finished };
static struct ext_foreign_toplevel_list_v1 *list;
static void g_add(void *d, struct wl_registry *r, uint32_t n, const char *i, uint32_t v) {
  if (!strcmp(i, ext_foreign_toplevel_list_v1_interface.name)) {
    list = wl_registry_bind(r, n, &ext_foreign_toplevel_list_v1_interface, 1);
    ext_foreign_toplevel_list_v1_add_listener(list, &ll, NULL);
  }
}
static void g_rm(void *d, struct wl_registry *r, uint32_t n) {}
static const struct wl_registry_listener rl = { g_add, g_rm };
int main(void) {
  struct wl_display *dpy = wl_display_connect(NULL);
  if (!dpy) { fprintf(stderr, "no display\n"); return 1; }
  struct wl_registry *reg = wl_display_get_registry(dpy);
  wl_registry_add_listener(reg, &rl, NULL);
  wl_display_roundtrip(dpy); wl_display_roundtrip(dpy); wl_display_roundtrip(dpy);
  if (!list) { fprintf(stderr, "no ext_foreign_toplevel_list_v1\n"); return 2; }
  for (struct tl *t = head; t; t = t->next) printf("%s\t%s\t%s\n", t->id, t->app, t->title);
  return 0;
}
