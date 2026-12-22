/* Types shared by the dseg-sym test firmware. */
#ifndef MOTOR_H
#define MOTOR_H

#include <stdbool.h>
#include <stdint.h>

typedef enum {
    MOTOR_IDLE = 0,
    MOTOR_RUN = 2,
    MOTOR_FAULT = 7,
} motor_state_t;

struct pid_ctrl {
    float kp;
    float ki;
    float kd;
    float integral;
    int32_t last_error;
};

typedef struct {
    motor_state_t state;
    int32_t speed;
    struct pid_ctrl pid;
    uint8_t samples[8];
    const char *name;
    uint16_t flags : 4;
    uint16_t mode : 3;
    bool enabled;
} motor_t;

union word {
    uint32_t u;
    float f;
    uint8_t bytes[4];
};

extern motor_t g_motor;
extern uint32_t errors[4];

int32_t ratio(int32_t a, int32_t b);
uint32_t util_count(void);

#endif
