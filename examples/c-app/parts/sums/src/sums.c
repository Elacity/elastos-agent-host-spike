/* A part that works out a sum: numbers with + - * / and brackets. */
#include <elastos_part.h>
#include <ctype.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

static const char *at;    /* what is still to read */
static const char *wrong; /* the first thing that went wrong */

static double sum(int depth);

static char peek(void)
{
    while (isspace(*at))
        at++;
    return *at;
}

static bool took(char c)
{
    if (peek() != c)
        return false;
    at++;
    return true;
}

static double number(void)
{
    double value = 0, place = 1;
    if (!isdigit(peek()) && *at != '.') {
        wrong = wrong ? wrong : "a number is missing";
        return 0;
    }
    for (; isdigit(*at); at++)
        value = value * 10 + (*at - '0');
    if (*at == '.')
        for (at++; isdigit(*at); at++)
            value += (*at - '0') * (place /= 10);
    return value;
}

static double factor(int depth)
{
    if (depth > 100) {
        wrong = wrong ? wrong : "too many brackets";
        return 0;
    }
    if (took('-'))
        return -factor(depth + 1);
    if (!took('('))
        return number();
    double value = sum(depth + 1);
    if (!took(')'))
        wrong = wrong ? wrong : "a bracket is not closed";
    return value;
}

static double product(int depth)
{
    double value = factor(depth);
    for (;;) {
        if (took('*')) {
            value *= factor(depth);
        } else if (took('/')) {
            double by = factor(depth);
            if (by == 0)
                wrong = wrong ? wrong : "nothing can be divided by 0";
            value /= by;
        } else {
            return value;
        }
    }
}

static double sum(int depth)
{
    double value = product(depth);
    for (;;) {
        if (took('+'))
            value += product(depth);
        else if (took('-'))
            value -= product(depth);
        else
            return value;
    }
}

int main(void)
{
    size_t size;
    at = part_input(&size);
    double value = sum(0);
    if (!wrong && peek())
        wrong = "that is no sum";
    if (!wrong && !(fabs(value) < 1e15))
        wrong = "the number is too large";
    if (wrong) {
        part_printf("? %s", wrong);
        return 0;
    }
    /* Up to nine places, without the zeros at the end. */
    char text[40];
    int end = snprintf(text, sizeof text, "%.9f", value);
    while (text[end - 1] == '0')
        end--;
    if (text[end - 1] == '.')
        end--;
    text[end] = 0;
    part_printf("%s", strcmp(text, "-0") ? text : "0");
    return 0;
}
