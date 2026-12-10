# The scryport C adapter: libscryport.a, its tests, and a check of the compiled-out build.
#
#   make            build/libscryport.a
#   make check      the C unit tests, the C++ program, the compiled-out object
#   make install    PREFIX=/usr/local: lib/libscryport.a and include/scryport.h
#   make clean
#
# Sanitizers: make BUILD=build-asan CFLAGS='-O1 -g -fsanitize=address,undefined' \
#                  LDFLAGS='-fsanitize=address,undefined' check

CC ?= cc
CXX ?= c++
AR ?= ar
CFLAGS ?= -O2 -g
LDFLAGS ?=
BUILD ?= build
PREFIX ?= /usr/local

WARN = -std=c11 -Wall -Wextra -Wpedantic -Werror
CXXWARN = -std=c++17 -Wall -Wextra -Werror

.PHONY: all check install clean

all: $(BUILD)/libscryport.a

$(BUILD):
	mkdir -p $(BUILD)

$(BUILD)/scryport.o: scryport.c scryport.h | $(BUILD)
	$(CC) $(WARN) $(CFLAGS) -fPIC -c scryport.c -o $@

$(BUILD)/scryport_off.o: scryport.c scryport.h | $(BUILD)
	$(CC) $(WARN) $(CFLAGS) -DSCRYPORT_ADAPTER=0 -c scryport.c -o $@

$(BUILD)/libscryport.a: $(BUILD)/scryport.o
	rm -f $@
	$(AR) rcs $@ $(BUILD)/scryport.o

$(BUILD)/scryport_test: scryport_test.c scryport.h $(BUILD)/libscryport.a | $(BUILD)
	$(CC) $(WARN) $(CFLAGS) scryport_test.c $(BUILD)/libscryport.a $(LDFLAGS) -o $@

$(BUILD)/scryport_off_test: scryport_test.c scryport.h $(BUILD)/scryport_off.o | $(BUILD)
	$(CC) $(WARN) $(CFLAGS) -DSCRYPORT_TEST_DISABLED scryport_test.c $(BUILD)/scryport_off.o $(LDFLAGS) -o $@

$(BUILD)/scryport_cxx_test: scryport_cxx_test.cpp scryport.h $(BUILD)/libscryport.a | $(BUILD)
	$(CXX) $(CXXWARN) $(CFLAGS) scryport_cxx_test.cpp $(BUILD)/libscryport.a $(LDFLAGS) -o $@

check: $(BUILD)/scryport_test $(BUILD)/scryport_off_test $(BUILD)/scryport_cxx_test $(BUILD)/scryport_off.o
	$(BUILD)/scryport_test
	$(BUILD)/scryport_off_test
	$(BUILD)/scryport_cxx_test
	@if grep -q SCRYPORT_DEBUG_SOCKET $(BUILD)/scryport_off.o; then \
		echo "FAIL: the compiled-out object contains SCRYPORT_DEBUG_SOCKET"; exit 1; fi
	@if ! grep -q SCRYPORT_DEBUG_SOCKET $(BUILD)/scryport.o; then \
		echo "FAIL: the adapter object does not contain SCRYPORT_DEBUG_SOCKET"; exit 1; fi
	@echo "make check: ok"

install: $(BUILD)/libscryport.a
	mkdir -p $(PREFIX)/lib $(PREFIX)/include
	cp $(BUILD)/libscryport.a $(PREFIX)/lib/libscryport.a
	cp scryport.h $(PREFIX)/include/scryport.h

clean:
	rm -rf $(BUILD)
