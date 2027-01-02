// Stays in a simulator and switches the keyboard its apps type with.
//
// tern-server compiles this with the Xcode of the simulator's Mac and runs it
// with `simctl spawn` (helper.rs). It does over and over what would take a
// program started anew each time, about a second in all. What it writes and
// posts is explained in ../language.rs.
//
// It reads a request a line and knows two:
//
//   look              answers what iOS says of its keyboards, then `end`
//   set <keyboard>    switches to the keyboard, and answers `done` or `failed`
//
// It ends with its input, so it never outlives the server, and by itself when
// nobody asked anything for a while.

#include <CoreFoundation/CoreFoundation.h>
#include <notify.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/sysctl.h>
#include <time.h>
#include <unistd.h>

#define KEYBOARDS CFSTR("com.apple.keyboard.preferences")
#define LAST_USED CFSTR("KeyboardLastUsed")
// Longer than the name of any keyboard with its layouts.
#define LINE 256
// How long an open app gets to switch before it reads its key layout again. With
// no wait at all, 1 of 12 kept the layout from before.
#define SWITCHING_MICROSECONDS 100000
// The same for the first switch in a simulator that started just now, where an app
// stops for a moment as it brings up its keyboard. A key it gets before it heard of
// the change has it read the layout of the keyboard from before.
#define FIRST_SWITCHING_MICROSECONDS 400000
#define STARTED_JUST_NOW_SECONDS (5 * 60)
// An app that switched less than about half a second ago passes over the change,
// and takes it when it is told once more. Told once, 4 of 12 quick switches kept
// the keyboard from before. Told twice, none of 300 did.
#define TELLING_AGAIN_MICROSECONDS 50000
#define IDLE_MILLISECONDS (10 * 60 * 1000)
// One request takes half a second at most. Stuck in the system, the helper would
// not see its input end.
#define STUCK_SECONDS 10

// Whether `text` can be a keyboard, such as `en_US@sw=QWERTY;hw=U.S. International - PC`:
// one line of ASCII.
static bool is_keyboard(const char *text) {
	size_t length = strlen(text);
	for (size_t i = 0; i < length; i++)
		if (text[i] < ' ' || text[i] > '~') return false;
	return length > 0 && length < LINE - 8;
}

static void say_keyboard(const char *what, CFTypeRef value) {
	char text[LINE];
	if (value && CFGetTypeID(value) == CFStringGetTypeID()
		&& CFStringGetCString(value, text, sizeof text, kCFStringEncodingUTF8) && is_keyboard(text))
		printf("%s %s\n", what, text);
}

static void say_keyboards(const char *what, CFTypeRef value) {
	if (!value || CFGetTypeID(value) != CFArrayGetTypeID()) return;
	for (CFIndex i = 0; i < CFArrayGetCount(value); i++)
		say_keyboard(what, CFArrayGetValueAtIndex(value, i));
}

static void say_used(const void *key, const void *value, void *context) {
	(void)key;
	(void)context;
	say_keyboard("used", value);
}

static CFTypeRef global(CFStringRef key) {
	return CFPreferencesCopyValue(key, kCFPreferencesAnyApplication, kCFPreferencesCurrentUser, kCFPreferencesAnyHost);
}

static void look(void) {
	CFPreferencesAppSynchronize(KEYBOARDS);
	CFPreferencesSynchronize(kCFPreferencesAnyApplication, kCFPreferencesCurrentUser, kCFPreferencesAnyHost);
	const char *root = getenv("SIMULATOR_ROOT");
	if (root && !strchr(root, '\n')) printf("root %s\n", root);
	CFTypeRef last = CFPreferencesCopyAppValue(LAST_USED, KEYBOARDS);
	say_keyboard("last", last);
	if (last) CFRelease(last);
	CFTypeRef used = CFPreferencesCopyAppValue(CFSTR("KeyboardLastUsedForLanguage"), KEYBOARDS);
	if (used && CFGetTypeID(used) == CFDictionaryGetTypeID()) CFDictionaryApplyFunction(used, say_used, NULL);
	if (used) CFRelease(used);
	// iOS keeps the list only once the user changed it. Until then it has the one
	// it starts with in the simulator's region.
	CFTypeRef listed = global(CFSTR("AppleKeyboards"));
	if (!listed) listed = global(CFSTR("ApplePasscodeKeyboards"));
	say_keyboards("keyboard", listed);
	if (listed) CFRelease(listed);
	puts("end");
}

// Whether the simulator started just now, or cannot tell. Its first process is the
// one that runs this.
static bool started_just_now(void) {
	int name[] = { CTL_KERN, KERN_PROC, KERN_PROC_PID, getppid() };
	struct kinfo_proc first;
	size_t size = sizeof first;
	if (sysctl(name, 4, &first, &size, NULL, 0) != 0 || size != sizeof first) return true;
	return time(NULL) - first.kp_proc.p_starttime.tv_sec < STARTED_JUST_NOW_SECONDS;
}

// Writes the keyboard and has the open apps read it.
static bool tell(CFStringRef keyboard) {
	CFPreferencesSetAppValue(LAST_USED, keyboard, KEYBOARDS);
	return CFPreferencesAppSynchronize(KEYBOARDS)
		&& notify_post("AppleKeyboardsPreferencesChangedNotification") == NOTIFY_STATUS_OK;
}

static bool set(const char *keyboard, int attached) {
	CFStringRef name = CFStringCreateWithCString(NULL, keyboard, kCFStringEncodingUTF8);
	if (!name) return false;
	bool told = tell(name);
	usleep(TELLING_AGAIN_MICROSECONDS);
	told = told && tell(name);
	CFRelease(name);
	if (!told) return false;
	static bool switched = false;
	usleep(!switched && started_just_now() ? FIRST_SWITCHING_MICROSECONDS : SWITCHING_MICROSECONDS);
	switched = true;
	uint64_t state = 0;
	if (notify_get_state(attached, &state) != NOTIFY_STATUS_OK) return false;
	// Another type of keyboard, from 1 to 255, and the rest as it is.
	uint64_t type = ((state >> 16) & 0xff) % 0xff + 1;
	return notify_set_state(attached, (state & ~((uint64_t)0xff << 16)) | type << 16) == NOTIFY_STATUS_OK;
}

int main(void) {
	int attached = 0;
	if (notify_register_check("GSEventHardwareKeyboardAttached", &attached) != NOTIFY_STATUS_OK) return 1;
	// Nothing read ahead, or `poll` would not see a request that came with another.
	setvbuf(stdin, NULL, _IONBF, 0);
	puts("ready");
	fflush(stdout);
	char line[LINE];
	struct pollfd input = { .fd = STDIN_FILENO, .events = POLLIN };
	bool whole = true;
	while (poll(&input, 1, IDLE_MILLISECONDS) > 0 && fgets(line, sizeof line, stdin)) {
		char *end = strchr(line, '\n');
		bool rest = !whole;
		whole = end != NULL;
		// A line too long for a request, and its rest.
		if (rest || !whole) continue;
		*end = '\0';
		alarm(STUCK_SECONDS);
		if (strcmp(line, "look") == 0) look();
		else if (strncmp(line, "set ", 4) == 0 && is_keyboard(line + 4)) puts(set(line + 4, attached) ? "done" : "failed");
		fflush(stdout);
		alarm(0);
	}
	return 0;
}
