/* E2E 用最小 GTK3 应用：一个 entry，内容变化就写到 $OUT。 */
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>

static void write_out(GtkEditable *editable, gpointer unused) {
    (void)unused;
    const char *text = gtk_entry_get_text(GTK_ENTRY(editable));
    const char *path = getenv("OUT");
    if (!path) return;
    FILE *f = fopen(path, "w");
    if (!f) return;
    fputs(text, f);
    fclose(f);
}

int main(int argc, char **argv) {
    g_set_prgname("e2e-gtk");
    gtk_init(&argc, &argv);
    GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(win), "e2e-gtk");
    gtk_window_set_default_size(GTK_WINDOW(win), 700, 200);
    GtkWidget *entry = gtk_entry_new();
    g_signal_connect(entry, "changed", G_CALLBACK(write_out), NULL);
    gtk_container_add(GTK_CONTAINER(win), entry);
    gtk_widget_show_all(win);
    gtk_widget_grab_focus(entry);
    g_signal_connect(win, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    write_out(GTK_EDITABLE(entry), NULL);
    gtk_main();
    return 0;
}
