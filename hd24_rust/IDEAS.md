* need to implement track slip, it's missing

* need to clean up transfer code, it's getting hairy

* Use "smart" drive image as overlay similar to header files

A "smart" drive image could be overlaid
on top of another drive image (be it smart or not).
This is similar to what we already do for drive headers
which we overlay on top of a real drive. The difference
is that a smart image could be used to randomly overlay
particular sections anywhere on an existing drive since,
since the smartimage only contains certain sectors.
Missing sectors would be taken from the image below it.

By layering serveral overlays, this would allow smart
drive images to be used for non-destructive edits
or to serve as undo buffer.

"Unmount" of drive could do the actual commit.

* Dual drive support - in conjunction with "smart"
drive images this would allow us to backup projects
to the next drive, resulting into files much smaller
than a real drive image.

* realtime recording
  (turns hd24connect into a virtual hd24 recorder)

* Allow storing data in zero track songs
  These songs can still take up space on the drive.

* Background transfer jobs - Transfer button would
  queue the transfer job for background processing
  rather than doing a foreground transfer.
  Status could be displayed on a separate "Jobs" tab.

* Signal generators for "copy to hd24" tab; need to
  figure out the UI for that as we may not want to
  have each signal be identical for each channel.
  Think "sine wave" -> We might want to spec freq/dB
  "smpte" -> we might want to spec offset,
  "metronome" -> bpm and measure, etc.
  Such signal generators could prove useful for
  unit testing (OTOH we can also generate a file,
  transfer that with regular file transfer, and 
  then validate the transfer was correct by
  transferring back and comparing)

* Track arming:
  keep state of last track armed.
  Long-click on track arm will arm all tracks
  from last armed track to long-clicked track.

