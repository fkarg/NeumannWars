/* Regenerate the Rust motion fixtures from Linux ARM64 (GCC 14.3.0) and NewtonWars
 * da43e8ffbd9aa1f4a50be76d1358479cc370ead3. Use a clean checkout of that
 * revision at ../NewtonWars and run from the NeumannWars repository root.
 *
 * cc -O2 -ffp-contract=off -ffunction-sections -fdata-sections \
 *   -I ../NewtonWars scripts/newtonwars_motion_reference.c \
 *   ../NewtonWars/vector.c ../NewtonWars/config.c \
 *   -Wl,--gc-sections -lm -o /tmp/newtonwars-motion-reference
 * /tmp/newtonwars-motion-reference
 *
 * The fixed scene permits stepping the original integrator without starting
 * the server or invoking C randomness. Only linked motion code is used.
 */
#include <inttypes.h>
#include <stdint.h>
#include <string.h>

#include "simulation.c"

static void print_vec(Vec2d vector)
{
    uint64_t x, y;
    memcpy(&x, &vector.x, sizeof x);
    memcpy(&y, &vector.y, sizeof y);
    printf(" [0x%016" PRIx64 ", 0x%016" PRIx64 "]", x, y);
}

int main(void)
{
    SimPlanet wells[] = {
        {{950.0, 565.0}, 28.0, 0.0},
        {{1100.0, 300.0}, 32.0, 0.0},
    };
    for (size_t i = 0; i < sizeof wells / sizeof wells[0]; ++i) {
        double radius = wells[i].radius;
        wells[i].mass = radius * radius * radius / 10.0;
    }

    planet = wells;
    conf.numPlanets = sizeof wells / sizeof wells[0];
    conf.segmentSteps = 25;

    SimMissile shot = {.position = {850.0, 500.0}, .speed = {22.0, 0.0}};
    shot.acceleration = acc(shot.position);
    for (int step = 0; step <= 500; ++step) {
        if (step <= 1 || step == 25 || step == 125 || step == 250 || step == 500) {
            printf("%d", step);
            print_vec(shot.position);
            print_vec(shot.speed);
            print_vec(shot.acceleration);
            printf("\n");
        }
        stepIntegrate(&shot);
    }
}
