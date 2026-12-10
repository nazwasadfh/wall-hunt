# The `.lwall` format, version 1

A `.lwall` file stores a procedural scene. It contains no pixels or frames:
the player rebuilds everything from parameters and random seeds, so the same
file always produces the same scene.

## Layout

All integers are little-endian.

```text
offset  size  field
0       4     magic, ASCII "LWAL"
4       2     format version (u16), currently 1
6       2     chunk count (u16)
8       ...   chunks, back to back
```

Each chunk:

```text
offset  size  field
0       4     tag, 4 ASCII bytes
4       4     flags (u32)
8       4     stored length in bytes (u32)
12      4     raw length in bytes, after decompression (u32)
16      4     CRC-32 (IEEE) of the raw bytes (u32)
20      n     data, `stored length` bytes
```

Flags:

| Bit | Meaning |
| --- | --- |
| 0 | data is raw DEFLATE (RFC 1951) compressed |

Readers skip chunks whose tag they do not know. A reader refuses files with a
version higher than it supports.

## Chunks

### `SCNE`: scene (required)

The scene encoded as [MessagePack](https://msgpack.org) with named fields. The
schema is the `Scene` struct in [`src/scene.rs`](../src/scene.rs). Missing
fields take their defaults, so files written by older tools keep working
when fields are added.

Elements are maps with a `type` field (`heart`, `eye`, `skull`, `branches`,
`ring`, `rays`, `arm`, `particles`, `lightning`, `glow`) plus that element's fields.

### Reserved tags

| Tag | Planned use |
| --- | --- |
| `IMGS` | embedded line-art images (PNG) for custom layers |
| `THMB` | small preview thumbnail for wallpaper pickers |

## Source form

The same schema reads from TOML, which is the format to edit by hand.
`wall-hunt pack` turns TOML into `.lwall`, and `wall-hunt unpack` turns it
back. Comments in the TOML are not kept.
