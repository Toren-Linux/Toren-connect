// The Rust engine, the same one the computer runs. See phone/src/bridge.rs.
// Every string that is returned goes back to toren_free.
char *toren_start(const char *config);
char *toren_ask(const char *question);
char *toren_next(void);
char *toren_send_file(const char *id, const char *path, const char *name);
void toren_free(char *string);
