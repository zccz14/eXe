CC ?= gcc
PKG_DEPS = gtk4 libadwaita-1 json-glib-1.0 gio-2.0
CFLAGS ?= -O2 -std=c11 -Wall -Wextra -Werror -Wno-unused-parameter
PKG_CFLAGS := $(shell pkg-config --cflags $(PKG_DEPS))
PKG_LIBS := $(shell pkg-config --libs $(PKG_DEPS))

SRCS = src/main.c src/core.c src/permissions.c src/tray.c src/ui.c
TARGET = exe-app

all: $(TARGET)

$(TARGET): $(SRCS) src/exe_app.h
	$(CC) $(CFLAGS) $(PKG_CFLAGS) -o $(TARGET) $(SRCS) $(PKG_LIBS)

clean:
	rm -f $(TARGET)

.PHONY: all clean
