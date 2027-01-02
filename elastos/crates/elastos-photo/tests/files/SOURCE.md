# Photo test pixels

photo.rgb entered the test in bead1d777a. It stores 64 × 48 pixels in
row order as red, green and blue bytes without a header. The picture
matches the landscape in capsules/home/browser/gui/wallpaper.webp
scaled to that rectangle. The resampling method is OPEN.

Use the stored 9,216 bytes as the master for the conversion fixtures.
The comparisons in ../files.rs use that exact input. The landscape is our
own picture under MIT, and so are these pixels. See
capsules/home/browser/gui/SOURCE.md.
