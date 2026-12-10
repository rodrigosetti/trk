"""pyte's alternate-screen adapter for replaying real terminal output."""
from copy import deepcopy

import pyte


class TourScreen(pyte.Screen):
    """Honor the DEC 1049 buffer swap used by ratatui and vi."""

    def select_graphic_rendition(self, *attrs, **kwargs):
        # xterm's private modify-key reporting is not a color change.
        if not kwargs.get("private"):
            super().select_graphic_rendition(*attrs)
    def write_process_input(self, data):
        if hasattr(self, "respond"):
            self.respond(data)


    def set_mode(self, *modes, **kwargs):
        if kwargs.get("private") and 1049 in modes:
            self.normal_buffer = deepcopy(self.buffer)
            self.normal_cursor = deepcopy(self.cursor)
            self.erase_in_display(2)
            self.cursor_position()
        super().set_mode(*modes, **kwargs)

    def reset_mode(self, *modes, **kwargs):
        super().reset_mode(*modes, **kwargs)
        if kwargs.get("private") and 1049 in modes and hasattr(self, "normal_buffer"):
            self.buffer = self.normal_buffer
            self.cursor = self.normal_cursor
            self.dirty.update(range(self.lines))
            del self.normal_buffer
            del self.normal_cursor
