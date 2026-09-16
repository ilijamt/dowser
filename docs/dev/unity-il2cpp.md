# Unity IL2CPP and asset engines

Reading a Unity IL2CPP game's classes, fields, methods and objects from its memory, the named
paths built on them, and engine support on top (Photon Quantum).

Code: `daemon/src/il2cpp.rs` (detection, layouts, classes, metadata), `il2cpp/path.rs` (named
paths), `il2cpp/dict.rs` (dictionaries), `il2cpp/owners.rs` (owners, instances),
`engine/unity.rs`, `engine/unity/{browse,copies,instances}.rs`, `engine/presets.rs`,
`engines/mod.rs` (`Hints`, `AssetTable`), `engines/quantum.rs`, `engines/quantum/*.rs`,
`engines/localization.rs`. Fakes for tests: `il2cpp::fake`, `fake_dict`, `fake_quantum`,
`fake_random`, `fake_loc`.

## Approach

Read the runtime's own structures, which IL2CPP fills as classes are used. Do not parse the
registration tables in `GameAssembly` by heuristics: that is the fragile part of other dumpers.
The metadata file is used to check the version and for strings: IL2CPP maps
`global-metadata.dat` into the process, and names are `char*` into that mapping.

## Detection

- A `GameAssembly.dll` (Proton) or `GameAssembly.so` (native Linux) module, and the metadata
  mapped in the process. Check the magic `0xFAB11BAF` and the version. An unsupported version says
  "IL2CPP version N is not supported"; an encrypted or moved metadata file is reported, not worked
  around.
- The layouts are the same under MSVC and GCC/Clang on x86-64, so one layout table per IL2CPP
  version serves both. 64-bit only.
- The class table is `s_TypeInfoDefinitionTable`: a heap array of one `Il2CppClass*` per type
  definition, null until the class is first used. Find it once per attach by scanning the
  module's writable data (a PE's writable sections, an ELF's writable `PT_LOAD` segments,
  including `.bss`) for a pointer to an array of that length whose first 64 entries are classes or
  nulls (at least two classes) and that holds classes or nulls at 64 places over its length.
- Detection happens on first use after attach and is retried at most every 5 s while it fails,
  off the freezer thread.
- `first_arg` is `rcx` for a PE image and `rdi` for an ELF one. Catch on a method uses it.

## Layouts (metadata v39)

- Metadata header: (offset, size, count) triples after magic and version. Strings are section 2,
  type definitions section 19. An entry's size is size / count, never a constant.
- `Il2CppClass`: image 0x00, name 0x10, namespace 0x18, `byval_arg` 0x20, element class 0x40,
  parent 0x58, `klass` (itself) 0x78, fields 0x80, methods 0x98, static fields 0xb8, element size
  0x104, static fields size 0x10c, method count u16 0x120, field count u16 0x124.
- `FieldInfo` (32 bytes): name, type, parent, offset, token.
- `Il2CppType`: data, then `attrs:16` and `type:8` in one 32-bit unit. For class and valuetype
  the data points at the type definition; for genericinst at `{type, class_inst}`.
- `MethodInfo`: code 0x00, name 0x18, klass 0x20, return type 0x28, parameters 0x30, flags u16
  0x4c, parameter count u8 0x52.
- Arrays: length at 0x18, data at 0x20, element i at 0x20 + i × element size.
- Objects start with their `Il2CppClass*`. Field offsets include the 16-byte object header, so a
  struct read in place (outside a boxed object) takes 16 off.

## Methods from the metadata

IL2CPP fills a class's `MethodInfo`s lazily, only when something asks by reflection. A method
that is only called directly has code but no `MethodInfo`, so the class's `methods` can be null.

- Fallback: the class's image (`Il2CppImage.codeGenModule` at 0x38) gives the
  `Il2CppCodeGenModule` (`methodPointerCount` 0x08, `methodPointers` 0x10), indexed by the
  method token's row. Names, parameters, flags and tokens come from the metadata's method
  definitions (section 5), the type definition's `methodStart` and count, and parameters
  (section 10).
- Parameter types are told apart by comparing type indexes with the `byvalTypeIndex` of
  `System.Int32`, `System.Single` and so on.
- Index widths (1, 2 or 4 bytes) are worked out from the entry sizes for any version; with
  impossible widths the fallback is off.
- Generic methods and methods of generic classes have no `methodPointers` entry and are left out.

## Named paths

A base like `GameManager::_instance.player.stats[Health]` reaches a value by names, so
an address list entry survives game updates (offsets and table indexes change; names rarely do).

- `Class::field` starts at a static field. `Class` is `Namespace.Name`, or `Name` when only one
  class has it; an ambiguous name is refused.
- `.field` follows a field. `.Game` also matches the backing field `<Game>k__BackingField`.
- `[n]` indexes an array or a `List<T>` (`_items`, `_size`). On a `Dictionary` it looks up the key:
  enum names or numbers, struct parts separated by commas.
- `@<id>` or `@<name>` starts at an engine asset's object; `@0x...` starts at an object at that
  address, its class read from its header.
- A variable can hold the start of a path, and `$v.field` continues it.
- Resolution happens on every read. A reference field is followed through the object's own
  class, so a subclass's fields are found. A struct field is inline. `resolve_path` is the one
  walker for the address list and the browser; `walk_with` takes the asset lookup as a closure,
  so the resolver stays engine-free.
- A path whose first class is not loaded yet answers 409.

## Dictionaries

`System.Collections.Generic.Dictionary\`2`, read from the runtime: fields by name (`_buckets`,
`_entries`, `_count`, `_freeList`, `_freeCount`, `_version`, `_comparer`, also without `_`).

- Buckets are 1-based (0 = empty), as in .NET Core 3+. Removed entries (`next` ≤ −2) are skipped.
- Enum keys are named through the metadata's field default values.
- Hashes of new keys are never assumed. Candidate rules are tested against every existing entry;
  a key is added only when all fitting rules agree.
- Set writes in place. Add and remove rebuild the entries in order, the buckets, `_count` and
  `_version`. Refused when `_freeCount` is not 0 or the array is full.

## Copies and writes

Games keep copies of their state (Photon Quantum keeps one per frame). Every copy is on by
default in the UI.

- The copies of an object are objects of the same class and size with the same bytes, where a
  word that is a pointer in both counts as equal. A write goes to every copy that still holds
  the old value (`copies::still_holding`).
- Everything is planned before anything is written, and written with the game paused
  (`paused_writes`). A job blocks these writes.
- Memory scans for copies, owners and instances share their hits for 10 s per value.
- `Il2cpp::is_instance` keeps a hit only when it is not a class structure, its monitor is not a
  class, its size is readable, and its reference fields are null or point at objects.

## Asset engines

`engines/mod.rs`: `Hints` says what an engine knows about types (asset references, fixed-point
numbers, booleans); `AssetTable` is what it found, indexed by id and by name. Each engine is its
own `Feature` and one line in `engines::ALL`.

- Detection is a memory scan, refused while a job runs and retried after 5 s on failure.
- Names from the game's text (`engines/localization.rs`): Unity Localization's `StringTable`s,
  English when loaded. An asset matches a `<BASE>_NAME` key spelled like its name.

## Photon Quantum

- `AssetRef<Kind>` holds an `AssetGuid` (i64). The resource managers'
  `_byGuid: Dictionary<AssetGuid, AssetResource>` list every asset; `AssetResource.Path` names it
  and `Asset` gives its class.
- `FP` is a fixed-point number, raw `RawValue` with 16 fraction bits; `QBoolean` wraps an
  integer. Paths ending at either take the shown value and write the raw integer.
- Components in paths: on a `Quantum.Frame`, a field step that names a component type
  (`.Health`) is that component's storage, and `[4]` (entity index) or `[Player]` (the
  first entity that also has that component) picks an entity. Type ids come from
  `Quantum.ComponentTypeId::_reverseStringLookup`; layouts from field names
  (`_componentBuffers`, `_sparse`, `_blocksList`, `_blockCapacity`, `_stride`), never fixed
  offsets. Storage place 0 means none.
- Collections: fixed buffers (`<x>e__FixedBuffer`) read as arrays; `QListPtr`, `QDictionaryPtr`
  and `QHashSetPtr` properties are found by their getters' return types. A `Ptr` is an offset into
  the frame's heap (`FrameBase._heap`), so the frame travels with the path (`Slot::ctx`) and Every
  copy walks from each frame.
- `PathExt` is the hook the resolver calls when a field step finds no field. It keeps engine
  knowledge out of the IL2CPP reader.

## Presets

A preset is a list of `{path, value}` edits. Apply runs as a background job (`job.kind` `preset`)
through the browser's write. `{name}` inputs are substituted textually and checked at save time
with each input replaced by `0`. List edits are never recorded: they are not safe to repeat.
