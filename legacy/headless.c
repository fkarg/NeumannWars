/* Display and listener glue for the original NewtonWars core.
 * The palette initialization comes from NewtonWars display.c (see LICENSE).
 */
#include <sys/socket.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include "config.h"
#include "display.h"
#include "simulation.h"

typedef struct {
    unsigned char *data;
    uint32_t length;
} Frame;

_Static_assert(sizeof(Vec2f) == 8, "snapshot points must be pairs of floats");
_Static_assert(sizeof(double) == 8, "snapshot controls must be 64-bit floats");

static Frame snapshot;
static rgb palette[12];
static uint32_t round_number = 1, tick;
static int previous_mode, previous_remaining, listener_fd;

int nw_snapshot_start(int fd);
int nw_snapshot_ready(int final_frame);
void nw_snapshot_send(const unsigned char *data, uint32_t length);

static void append(Frame *frame, const void *value, size_t size)
{
    memcpy(frame->data + frame->length, value, size);
    frame->length += (uint32_t)size;
}

static void put_u32(Frame *frame, uint32_t value) { append(frame, &value, sizeof(value)); }
static void put_f32(Frame *frame, float value) { append(frame, &value, sizeof(value)); }

static void capture(int final_frame)
{
    if (!nw_snapshot_ready(final_frame)) return;
    Frame *frame = &snapshot;
    frame->length = 0;
    put_u32(frame, round_number);
    put_u32(frame, tick);
    put_u32(frame, final_frame);
    put_u32(frame, getMode() == MODE_BOARD);
    put_u32(frame, final_frame ? 0 : getTimeRemain());
    put_f32(frame, conf.battlefieldW);
    put_f32(frame, conf.battlefieldH);

    put_u32(frame, conf.numPlanets);
    for (int i = 0; i < conf.numPlanets; ++i) {
        SimPlanet *planet = getPlanet(i);
        put_f32(frame, planet->position.x);
        put_f32(frame, planet->position.y);
        put_f32(frame, planet->radius);
    }

    uint32_t players = 0;
    for (int i = 0; i < conf.maxPlayers; ++i) {
        if (getPlayer(i)->active) ++players;
    }
    put_u32(frame, players);
    for (int i = 0; i < conf.maxPlayers; ++i) {
        SimPlayer *player = getPlayer(i);
        if (!player->active) continue;
        put_u32(frame, i);
        put_f32(frame, player->position.x);
        put_f32(frame, player->position.y);
        put_u32(frame, player->kills);
        append(frame, player->name, sizeof(player->name));
    }

    uint32_t traces = 0;
    uint32_t trace_count_offset = frame->length;
    put_u32(frame, 0);
    for (int i = 0; i < conf.maxPlayers; ++i) {
        if (!getPlayer(i)->active) continue;
        for (int j = 0; j < conf.numShots; ++j) {
            SimShot *shot = getShot(i, j);
            if (shot->length <= 0 || shot->length > conf.maxSegments) continue;
            put_u32(frame, i);
            put_u32(frame, shot->missile.live != 0);
            append(frame, &shot->angle, sizeof(shot->angle));
            append(frame, &shot->velocity, sizeof(shot->velocity));
            put_u32(frame, shot->length);
            append(frame, shot->dot, (size_t)shot->length * sizeof(Vec2f));
            ++traces;
        }
    }
    memcpy(frame->data + trace_count_offset, &traces, sizeof(traces));
    nw_snapshot_send(frame->data, frame->length);
}

void initDisplay(int *argc, char **argv)
{
    (void)argc;
    (void)argv;
    for (int i = 0; i < conf.maxPlayers; ++i) {
        int base = conf.maxPlayers < 6 ? conf.maxPlayers : 6;
        palette[i] = hsv2rgb((hsv){360.0 / base * i + (i / 6) * 30.0, 0.8, 1.0});
    }
    /* Frame header, planets, players, then up to conf.numShots traces per player. */
    size_t max_frame = 40 + (size_t)conf.numPlanets * 12 + (size_t)conf.maxPlayers *
        (32 + (size_t)conf.numShots * (28 + (size_t)conf.maxSegments * sizeof(Vec2f)));
    snapshot.data = malloc(max_frame);
    if (!snapshot.data) exit(EXIT_FAILURE);
    previous_mode = getMode();
    previous_remaining = getTimeRemain();
    capture(0);
}

void stepDisplay(void) {}
void updateZoom(double zoom) { (void)zoom; }
void toggleFps(void) {}
rgb getColor(int player) { return palette[player]; }

void nw_step_simulation(void)
{
    int before = getMode();
    /* The original local reinitialize command runs during stepNetwork. */
    if (before == MODE_PLAYING &&
        (previous_mode == MODE_BOARD || getTimeRemain() > previous_remaining)) {
        ++round_number;
        tick = 0;
    }
    stepSimulation();
    ++tick;
    int after = getMode();
    if (before == MODE_PLAYING && after == MODE_BOARD) {
        capture(1);
        capture(0);
    } else if (before == MODE_BOARD && after == MODE_PLAYING) {
        ++round_number;
        tick = 0;
        capture(0);
    } else if (tick % 6 == 0) {
        capture(0);
    }
    previous_mode = after;
    previous_remaining = getTimeRemain();
}

/* Replace only the original bind operation with the socket from Rust;
 * the original loop still configures listen backlog, accepts and handles bots. */
int nw_bind(int fd, const struct sockaddr *address, socklen_t address_length)
{
    (void)address;
    (void)address_length;
    return dup2(listener_fd, fd) < 0 ? -1 : 0;
}

int nw_main(int argc, char **argv);

int main(int argc, char **argv)
{
    const char *inherited_listener = getenv("NEUMANNWARS_CORE_LISTENER");
    if (!inherited_listener || (listener_fd = atoi(inherited_listener)) < 3) {
        fputs("Start this core through neumannwars --newtonwars-core.\n", stderr);
        return EXIT_FAILURE;
    }
    int snapshot_fd;
    if ((snapshot_fd = dup(STDOUT_FILENO)) < 0 || dup2(STDERR_FILENO, STDOUT_FILENO) < 0) {
        perror("set up snapshot stream");
        return EXIT_FAILURE;
    }
    if (!nw_snapshot_start(snapshot_fd)) return EXIT_FAILURE;
    return nw_main(argc, argv);
}
