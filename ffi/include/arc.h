// MacArch's core, in Rust (core/ and media/), as C. The Swift module
// ArchimedesCore is written on this; see ffi/src/lib.rs for how things cross.
//
// `args` and `count` are a binary property list: an array of a call's
// arguments. An ArcReply's bytes are one too, an array holding the answer
// (or for something there may not be, an array of none or one), unless it
// says otherwise. When something can't be made, the result is null and
// `fault` has the error; free it like any reply.

#ifndef ARC_H
#define ARC_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct ArcEmbedded ArcEmbedded;
typedef struct ArcFloppy ArcFloppy;
typedef struct ArcFollower ArcFollower;
typedef struct ArcGateway ArcGateway;
typedef struct ArcHardDisc ArcHardDisc;
typedef struct ArcLauncher ArcLauncher;
typedef struct ArcLine ArcLine;
typedef struct ArcMachine ArcMachine;
typedef struct ArcObserver ArcObserver;
typedef struct ArcReader ArcReader;
typedef struct ArcResampler ArcResampler;
typedef struct ArcRewinder ArcRewinder;
typedef struct ArcStore ArcStore;
typedef struct ArcSymbols ArcSymbols;
typedef struct ArcTrace ArcTrace;
typedef struct ArcVolume ArcVolume;

// A run in progress: `arc_machine_begin_run` makes it.
typedef struct ArcRun {
    uint64_t target;
    uint64_t instructions_left;
    bool refused;
} ArcRun;

// How many samples at which rate.
typedef struct ArcSamples {
    double rate;
    size_t count;
} ArcSamples;

// MARK: Calls

// An answer on its way across: the property list, or a fault's if it failed.
typedef struct ArcReply {
    uint8_t *bytes;
    size_t count;
    bool failed;
} ArcReply;

void arc_reply_free(ArcReply reply);

// A call that needs no object: see `functions`.
ArcReply arc_call(const char *name, const uint8_t *args, size_t count);

// MARK: Making one

// From a configuration and a ROM, with these hard discs already open (or,
// if `hard_discs` is null, the configuration's).
ArcMachine *arc_machine_new(const uint8_t *args, size_t count, const ArcHardDisc *const *hard_discs,
    size_t hard_disc_count, ArcReply *fault);

// From a configuration, whose ROM and discs are read from their files.
ArcMachine *arc_machine_open(const uint8_t *args, size_t count, ArcReply *fault);

// From a snapshot. `args` are the snapshot, the ROM and the drives that
// `floppies` are for.
ArcMachine *arc_machine_restore(const uint8_t *args, size_t count, const ArcFloppy *const *floppies, const
    ArcHardDisc *const *hard_discs, size_t hard_disc_count, ArcReply *fault);

void arc_machine_free(ArcMachine *m);

// MARK: Running

ArcRun arc_machine_begin_run(ArcMachine *m, uint64_t target, uint64_t max_instructions);

// Runs on: -1 when a frame's been completed (call it again), or why the run
// has ended.
int32_t arc_machine_advance(ArcMachine *m, ArcRun *run);

void arc_machine_power_on(ArcMachine *m);

void arc_machine_reset(ArcMachine *m);

// Where a machine is, for what's asked often.
typedef struct ArcStatus {
    uint64_t ticks;
    uint64_t nominal_ticks;
    uint64_t frame_count;
    // The debugger's, and whether it's holding the machine.
    uint64_t stop_count;
    uint64_t keyboard_polls;
    int64_t reset_count;
    int64_t raster;
    size_t pending_input;
    bool powered_on;
    bool stopped;
    bool has_debugger;
    bool discs_busy;
} ArcStatus;

ArcStatus arc_machine_status(const ArcMachine *m);

uint64_t arc_machine_ticks(const ArcMachine *m);

// MARK: The CPU

typedef struct ArcCpu {
    uint32_t r[16];
    uint32_t pc;
    uint32_t psr;
    uint32_t current_instruction_address;
    uint64_t instruction_count;
} ArcCpu;

ArcCpu arc_machine_cpu(const ArcMachine *m);

// Sets R0 to R14, or R15 (16: only its PC, 17: its flags and mode).
void arc_machine_set_register(ArcMachine *m, size_t n, uint32_t value);

void arc_machine_banked_registers(const ArcMachine *m, uint32_t mode, uint32_t *out);

// MARK: Memory

// A byte as the debugger sees it, or -1 where there isn't one.
int32_t arc_machine_peek(const ArcMachine *m, uint32_t address, bool logical);

// A word, or -1.
int64_t arc_machine_peek_word(const ArcMachine *m, uint32_t address, bool logical);

bool arc_machine_poke(ArcMachine *m, uint32_t address, uint8_t value, bool logical);

// The physical address behind a logical one, or -1.
int64_t arc_machine_translate(const ArcMachine *m, uint32_t address);

// MARK: Picture and sound

// The latest complete frame. Its pixels are the machine's until it runs again.
typedef struct ArcFrame {
    const uint32_t *pixels;
    size_t width;
    size_t height;
    uint64_t number;
    int64_t scale_x;
    int64_t scale_y;
    int64_t pixel_clock_mhz;
    int64_t bits_per_pixel;
    bool has_display;
    int64_t display_x;
    int64_t display_y;
    int64_t display_width;
    int64_t display_height;
} ArcFrame;

ArcFrame arc_machine_frame(const ArcMachine *m);
// The latest complete frame's checksum, without copying it.
uint64_t arc_machine_frame_checksum(const ArcMachine *m);
// The checksum of a frame of these pixels.
uint64_t arc_frame_checksum(const uint32_t *pixels, size_t count, size_t width, size_t height);

// Keeps what VIDC plays for `arc_machine_sound` (or stops keeping it).
void arc_machine_listen(ArcMachine *m, bool on);

// What's been played since `arc_machine_sound_taken`: pairs of left and
// right samples, in runs at one rate. The machine's until it runs again.
typedef struct ArcSound {
    const float (*samples)[2];
    size_t count;
    const ArcSamples *runs;
    size_t run_count;
} ArcSound;

ArcSound arc_machine_sound(const ArcMachine *m);

void arc_machine_sound_taken(ArcMachine *m);

// Resamples a guest sample to the host's rate: see `BoxResampler`. Answers
// how many pairs of samples went into `out`, which has room for `room` of
// them (output_rate / input_rate + 1 is always enough).
size_t arc_resample(ArcResampler *r, float left, float right, double input_rate, float (*out)[2], size_t
    room);

ArcResampler *arc_resampler_new(double output_rate, float gain);

ArcResampler *arc_resampler_copy(const ArcResampler *r);

void arc_resampler_set_gain(ArcResampler *r, float gain);

void arc_resampler_free(ArcResampler *r);

// MARK: Input

void arc_machine_key(ArcMachine *m, uint8_t code, bool down);

void arc_machine_mouse(ArcMachine *m, int64_t dx, int64_t dy);

void arc_machine_release_keys(ArcMachine *m);

void arc_machine_pump_keyboard(ArcMachine *m);

// Where RISC OS's pointer is in the frame, and its hotspot, and whether it's on.
typedef struct ArcPointer {
    int64_t x;
    int64_t y;
    int64_t hotspot_x;
    int64_t hotspot_y;
    bool shown;
} ArcPointer;

ArcPointer arc_machine_pointer(const ArcMachine *m);

// MARK: Discs

// The disc in a drive (the machine's reference: retain it to keep it).
const ArcFloppy *arc_machine_floppy(const ArcMachine *m, size_t drive);

// Puts a disc in a drive, or takes it out (null); `log` says whether the
// machine's log mentions it.
void arc_machine_set_floppy(ArcMachine *m, const ArcFloppy *disc, size_t drive, bool log);

size_t arc_machine_hard_disc_count(const ArcMachine *m);

const ArcHardDisc *arc_machine_hard_disc(const ArcMachine *m, size_t drive);

// MARK: Everything else

ArcReply arc_machine_call(ArcMachine *m, const char *name, const uint8_t *args, size_t count);

// MARK: The rewinder

ArcRewinder *arc_rewinder_new(double interval_seconds, size_t capacity);

void arc_rewinder_free(ArcRewinder *r);

// Records the machine's live inputs from now on (and takes in those it has).
void arc_rewinder_attach(ArcRewinder *r, ArcMachine *m);

// Takes a point, if one's due or `now`.
void arc_rewinder_capture(ArcRewinder *r, ArcMachine *m, bool now);

void arc_rewinder_reset(ArcRewinder *r);

size_t arc_rewinder_count(const ArcRewinder *r);

typedef struct ArcPoint {
    uint64_t ticks;
    uint64_t instructions;
    // arc_rewinder_thumbnail_width by _height pixels, the rewinder's.
    const uint32_t *thumbnail;
} ArcPoint;

ArcPoint arc_rewinder_point(const ArcRewinder *r, size_t i);

size_t arc_rewinder_thumbnail_width(void);

size_t arc_rewinder_thumbnail_height(void);

bool arc_rewinder_hard_disc_changed(const ArcRewinder *r, uint64_t ticks, const ArcMachine *m);

ArcMachine *arc_rewinder_machine_at(ArcRewinder *r, uint64_t ticks, ArcMachine *m, ArcReply *fault);

ArcMachine *arc_rewinder_machine_at_instruction(ArcRewinder *r, uint64_t n, uint64_t ticks, ArcMachine *m,
    ArcReply *fault);

// MARK: The pointer follower

ArcFollower *arc_follower_new(void);

void arc_follower_free(ArcFollower *f);

void arc_follower_set_target(ArcFollower *f, bool active, int64_t x, int64_t y);

void arc_follower_frame(ArcFollower *f, ArcMachine *m);

void arc_follower_move_by(ArcMachine *m, int64_t dx, int64_t dy);

// MARK: The launcher

// `args`: the game's entry, as JSON.
ArcLauncher *arc_launcher_new(const uint8_t *args, size_t count, const ArcFloppy *const *floppies, size_t
    floppy_count, const ArcMachine *m, ArcReply *fault);

void arc_launcher_free(ArcLauncher *l);

// -1 nothing, -2 the start's been typed, -3 its icon's been clicked, or the
// disc that's gone in.
int64_t arc_launcher_step(ArcLauncher *l, ArcMachine *m);

void arc_launcher_insert(ArcLauncher *l, size_t index, ArcMachine *m);

bool arc_launcher_started(const ArcLauncher *l);

size_t arc_launcher_current_disc(const ArcLauncher *l);

// MARK: The debugger

// The profile: where the time went, by address (the hottest `top`) and by
// `symbols`' routines.
ArcReply arc_machine_profile(const ArcMachine *m, size_t top, const ArcSymbols *symbols);

// The debugger's symbols, or only those that have been added.
ArcSymbols *arc_machine_symbols(ArcMachine *m, bool only_loaded);

void arc_machine_add_symbols(ArcMachine *m, const ArcSymbols *added);

// Takes on another machine's debugger's breakpoints, symbols, log and
// trace setting.
void arc_machine_adopt_debugger(ArcMachine *m, const ArcMachine *other);

// Goes back: to the instruction before, or (`to_breakpoint`) to the last
// breakpoint's. The machine to carry on with.
ArcMachine *arc_machine_go_back(ArcMachine *m, ArcRewinder *rewinder, bool to_breakpoint, ArcReply *fault);

// MARK: Floppies

const ArcFloppy *arc_floppy_new(const char *name, const uint8_t *args, size_t count, ArcReply *fault);

void arc_floppy_retain(const ArcFloppy *f);

void arc_floppy_release(const ArcFloppy *f);

bool arc_floppy_is_modified(const ArcFloppy *f);

uint64_t arc_floppy_write_count(const ArcFloppy *f);

bool arc_floppy_write_protected(const ArcFloppy *f);

void arc_floppy_set_write_protected(const ArcFloppy *f, bool on);

ArcReply arc_floppy_call(const ArcFloppy *f, const char *name, const uint8_t *args, size_t count);

// MARK: Hard discs

const ArcHardDisc *arc_hard_disc_open(const char *path, int64_t sector_size, ArcReply *fault);

const ArcHardDisc *arc_hard_disc_create(const char *path, int64_t cylinders, int64_t heads, int64_t
    sectors_per_track, int64_t sector_size, ArcReply *fault);

void arc_hard_disc_retain(const ArcHardDisc *d);

void arc_hard_disc_release(const ArcHardDisc *d);

uint64_t arc_hard_disc_write_count(const ArcHardDisc *d);

bool arc_hard_disc_suppress_writes(const ArcHardDisc *d);

void arc_hard_disc_set_suppress_writes(const ArcHardDisc *d, bool on);

ArcReply arc_hard_disc_call(const ArcHardDisc *d, const char *name, const uint8_t *args, size_t count);

// MARK: Symbols

ArcSymbols *arc_symbols_new(void);

ArcSymbols *arc_symbols_built_in(void);

ArcSymbols *arc_symbols_load(const char *path, ArcReply *fault);

ArcSymbols *arc_symbols_parse(const char *text);

ArcSymbols *arc_symbols_copy(const ArcSymbols *t);

void arc_symbols_free(ArcSymbols *t);

size_t arc_symbols_count(const ArcSymbols *t);

size_t arc_symbols_line_count(const ArcSymbols *t);

void arc_symbols_merge(ArcSymbols *t, const ArcSymbols *other);

ArcReply arc_symbols_call(ArcSymbols *t, const char *name, const uint8_t *args, size_t count);

// MARK: The assembler and disassembler

// Assembles a file (its path), or a source and what to call it. Answers
// the origin, bytes, entry and warnings; the symbols are `symbols`' to have.
ArcReply arc_assemble(const char *source, const char *file, ArcSymbols **symbols);

// An instruction, with names for addresses from `symbols` if there are any.
// (Text, not a property list.)
ArcReply arc_disassemble(uint32_t instruction, uint32_t address, const ArcSymbols *symbols);

uint16_t arc_crc16(const uint8_t *data, size_t count);

// A picture (0xAARRGGBB, by rows) as a PNG file.
ArcReply arc_png(const uint32_t *pixels, size_t width, size_t height, size_t scale_x, size_t scale_y);

// MARK: ADFS volumes

// `args`: the bytes, the sector size, and the areas that can't be read.
ArcStore *arc_store_memory(const uint8_t *args, size_t count, ArcReply *fault);

ArcStore *arc_store_floppy(const ArcFloppy *f);

ArcStore *arc_store_file(const char *path, int64_t sector_size, bool writable, ArcReply *fault);

void arc_store_free(ArcStore *s);

int64_t arc_store_size(const ArcStore *s);

ArcReply arc_store_call(const ArcStore *s, const char *name, const uint8_t *args, size_t count);

ArcVolume *arc_volume_open(const ArcStore *s, ArcReply *fault);

ArcVolume *arc_volume_edit(const ArcStore *s, ArcReply *fault);

// Writes an edit's changes (and frees the volume); answers what they were.
ArcReply arc_volume_commit(ArcVolume *v);

void arc_volume_free(ArcVolume *v);

ArcReply arc_volume_call(ArcVolume *v, const char *name, const uint8_t *args, size_t count);

// MARK: The line

// A byte-time on the line. The symbol: 0 a flag, 1 `byte`, 2 a check byte,
// 3 an abort, 4 garbage.
typedef struct ArcLineEvent {
    uint64_t time;
    uint8_t station;
    uint8_t symbol;
    uint8_t byte;
    bool collided;
} ArcLineEvent;

ArcLine *arc_line_new(uint64_t delay);

void arc_line_free(ArcLine *l);

// The clock's rate in bits a second (0: no clock).
void arc_line_set_clock_rate(ArcLine *l, uint64_t rate);

// Whether to keep events for `arc_line_events`.
void arc_line_observe(ArcLine *l, bool on);

uint64_t arc_line_time(const ArcLine *l);

void arc_line_attach(ArcLine *l, ArcMachine *m);

void arc_line_detach(ArcLine *l, ArcMachine *m);

void arc_line_attach_gateway(ArcLine *l, const ArcGateway *g);

void arc_line_detach_gateway(ArcLine *l, const ArcGateway *g);

// The machines that will run (the others aren't listening), until it's
// said again.
void arc_line_set_running(ArcLine *l, const ArcMachine *const *machines, size_t count);

void arc_line_begin_quantum(ArcLine *l);

// Answers how many events there are to read.
size_t arc_line_end_quantum(ArcLine *l, uint64_t ticks);

// The last quantum's events, the line's until its next.
const ArcLineEvent *arc_line_events(const ArcLine *l);

// MARK: The trace

ArcTrace *arc_trace_new(size_t capacity);

void arc_trace_free(ArcTrace *t);

void arc_trace_observe(ArcTrace *t, ArcLineEvent event);

void arc_trace_clear(ArcTrace *t);

void arc_trace_set_recording(ArcTrace *t, bool on);

// Every frame ever assembled.
int64_t arc_trace_count(const ArcTrace *t);

// Frames after `id` (negative: all), newest last, at most `limit`.
ArcReply arc_trace_frames(const ArcTrace *t, int64_t id, size_t limit);

// MARK: The gateway

const ArcGateway *arc_gateway_new(void);

void arc_gateway_free(const ArcGateway *g);

ArcReply arc_gateway_call(const ArcGateway *g, const char *name, const uint8_t *args, size_t count);

// What it has for the room since last asked (an empty reply: nothing).
ArcReply arc_gateway_take_outbox(const ArcGateway *g);

// MARK: The Mandelbrot demo

ArcReader *arc_reader_new(void);

ArcReader *arc_reader_copy(const ArcReader *r);

void arc_reader_free(ArcReader *r);

// The message a frame carries, if it's one of the demo's.
ArcReply arc_reader_read(ArcReader *r, const uint8_t *args, size_t count);

ArcObserver *arc_observer_new(void);

ArcObserver *arc_observer_copy(const ArcObserver *o);

void arc_observer_free(ArcObserver *o);

// `args`: a list of frames.
ArcReply arc_observer_observe(ArcObserver *o, const uint8_t *args, size_t count);

void arc_observer_advance(ArcObserver *o, uint64_t ticks);

ArcReply arc_observer_state(const ArcObserver *o);

// The picture: escape counts, row by row, and which pixels are in it.
ArcReply arc_observer_picture(const ArcObserver *o);

// MARK: The embeddable machine

ArcEmbedded *arc_embedded_new(const uint8_t *args, size_t count, ArcReply *fault);

void arc_embedded_free(ArcEmbedded *e);

ArcMachine *arc_embedded_machine(ArcEmbedded *e);

ArcReply arc_embedded_call(ArcEmbedded *e, const char *name, const uint8_t *args, size_t count);

#ifdef __cplusplus
}
#endif

#endif
