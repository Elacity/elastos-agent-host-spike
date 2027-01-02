#ifndef ELASTOS_STRING_H
#define ELASTOS_STRING_H

#include <stddef.h>

void *memcpy(void *restrict to, const void *restrict from, size_t size);
void *memmove(void *to, const void *from, size_t size);
void *memset(void *at, int byte, size_t size);
int memcmp(const void *a, const void *b, size_t size);
void *memchr(const void *at, int byte, size_t size);

size_t strlen(const char *text);
size_t strnlen(const char *text, size_t most);
int strcmp(const char *a, const char *b);
int strncmp(const char *a, const char *b, size_t most);
char *strcpy(char *restrict to, const char *restrict from);
char *strncpy(char *restrict to, const char *restrict from, size_t size);
char *strcat(char *restrict to, const char *restrict from);
char *strncat(char *restrict to, const char *restrict from, size_t most);
char *strchr(const char *text, int c);
char *strrchr(const char *text, int c);
char *strstr(const char *text, const char *word);
size_t strspn(const char *text, const char *of);
size_t strcspn(const char *text, const char *until);
char *strpbrk(const char *text, const char *of);
char *strtok(char *restrict text, const char *restrict between);
char *strtok_r(char *restrict text, const char *restrict between, char **restrict left);
char *strdup(const char *text);

#endif
