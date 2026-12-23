# Third-party notices

deskwing includes work from these projects.

## get-windows

The rules for which windows count as open, and how the window of a Universal Windows Platform
application is matched to its process, are adapted from
[get-windows](https://github.com/sindresorhus/get-windows). It is available under the MIT
License:

```text
MIT License

Copyright (c) Sindre Sorhus <sindresorhus@gmail.com> (https://sindresorhus.com)

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```

## keyspy

The keyboard listeners follow the approach of the native key servers of
[keyspy](https://github.com/teomyth/keyspy), which continues
[node-global-key-listener](https://github.com/LaunchMenu/node-global-key-listener): a low-level
keyboard hook on Windows, an event tap on macOS and XInput 2 raw events on X11. It is available
under the MIT License:

```text
MIT License

Copyright (c) 2021 LaunchMenu

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Outfit

The wordmark in the logo is set in [Outfit](https://github.com/Outfitio/Outfit-Fonts),
Copyright 2021 The Outfit Project Authors, available under the SIL Open Font License 1.1.

## Dependencies

deskwing links the crates listed in [`Cargo.toml`](Cargo.toml), each under its own license. Most
are available under the MIT License or the Apache License 2.0. Two are not dual-licensed:
[xcap](https://github.com/nashaofu/xcap), used on macOS, is under the Apache License 2.0, and
[jpeg-encoder](https://github.com/vstroebel/jpeg-encoder) also carries the license of the
Independent JPEG Group. `cargo tree` lists them all.
