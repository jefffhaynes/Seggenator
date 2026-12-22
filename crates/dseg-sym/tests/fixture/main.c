/*
 * Test firmware for dseg-sym: a motor loop with structs, enums, bitfields, arrays, a
 * union, pointers, statics in two files, an inlined function and a division by zero.
 * The second call of motor_step divides by zero in ratio().
 */
#include "motor.h"

motor_t g_motor = {
    .state = MOTOR_RUN,
    .speed = -120,
    .pid = {.kp = 0.5f, .ki = 0.25f, .kd = 0.0f},
    .samples = {4, 3, 2, 1, 5, 6, 7, 8},
    .name = "left",
    .flags = 5,
    .mode = 3,
    .enabled = true,
};
uint32_t errors[4] = {0, 0, 3, 0};
volatile uint32_t g_ticks;
static int counter = 42;
int32_t *g_ptr = &g_motor.speed;
uint32_t g_table[64];
union word g_word = {.u = 0x3f800000};
motor_t *const g_motors[2] = {&g_motor, 0};

__attribute__((noinline)) int32_t pid_update(struct pid_ctrl *ctrl, int32_t error)
{
    int32_t delta = error - ctrl->last_error;
    ctrl->integral += ctrl->ki * (float)error;
    float out = ctrl->kp * (float)error + ctrl->integral + ctrl->kd * (float)delta;
    ctrl->last_error = error;
    return (int32_t)out;
}

static inline int32_t clamp(int32_t value, int32_t lo, int32_t hi)
{
    if (value < lo) {
        return lo;
    }
    if (value > hi) {
        return hi;
    }
    return value;
}

__attribute__((noinline)) void motor_step(motor_t *motor, int32_t target)
{
    int32_t error = target - motor->speed;
    int32_t out = pid_update(&motor->pid, error);
    motor->speed += clamp(out, -100, 100);
    uint8_t divisor = motor->samples[counter & 7];
    motor->samples[counter & 7] = divisor - 1;
    errors[2] += ratio(motor->speed, divisor - 1);
    counter++;
}

int main(void)
{
    for (;;) {
        g_ticks++;
        motor_step(&g_motor, 1000);
        g_word.u += util_count();
    }
}
