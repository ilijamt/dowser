//! A Photon Quantum game: a frame (reached from `Runner::Frame`) whose component storage
//! holds `Hittable` for entities 7, 4 and 9 over two blocks, `PlayerInfo` for entity 4 and
//! `WeaponUser` for entity 4; type ids by name in `ComponentTypeId::_reverseStringLookup`.
//! `WeaponUser` has a fixed buffer `_weapons_` (16 bytes) with a `FixedArray<int>` getter
//! `weapons`, and `QListPtr<int>` getters `items` (11, 22, 33 in the frame's heap) and
//! `empty` (a null `Ptr`). `Runner::Decoy` is an object that is not a frame. A copy of the
//! frame, with its own storage and heap holding the same, sits on the heap.
use super::fake::*;
use super::fake_loc::Heap;
use super::*;
use crate::memory::FakeMemory;

pub const NAMES: [(&str, &str); 22] = [
    ("Quantum", "Frame"),
    ("Quantum.Core", "FrameBase"),
    ("Quantum", "ComponentTypeId"),
    ("Quantum", "ComponentDataBuffer"),
    ("", "Block"),
    ("Quantum", "EntityRef"),
    ("Quantum", "Hittable"),
    ("Quantum", "PlayerInfo"),
    ("Photon.Deterministic", "FP"),
    ("System.Collections.Generic", "Dictionary`2"),
    ("", "Entry"),
    ("System", "String"),
    ("Game", "Runner"),
    ("System", "ValueType"),
    ("Quantum", "WeaponUser"),
    ("", "<_weapons_>e__FixedBuffer"),
    ("Quantum", "FixedArray`1"),
    ("Quantum.Collections", "QListPtr`1"),
    ("Quantum", "Ptr"),
    ("Quantum.Collections", "QListInternal"),
    ("Quantum.Collections", "QBuffer"),
    ("Quantum.Allocator", "Heap"),
];

/// A class's table index by full or bare name.
pub fn class(n: &str) -> Option<usize> {
    NAMES
        .iter()
        .position(|(ns, name)| *name == n || format!("{ns}.{name}") == n)
}

/// Where entity `e`'s Hittable is, and what it holds: currentHealth 10 × e, maxHealth
/// 100 (raw values, 16 fraction bits).
pub struct Built {
    pub mem: FakeMemory,
    pub ga: Module,
    pub hittable: Vec<(u64, u64)>,
    /// The same in the frame's copy.
    pub copy: Vec<(u64, u64)>,
    /// Entity 4's WeaponUser, in the frame and in its copy.
    pub weapon_user: [u64; 2],
    /// The `items` list's elements, in the frame's heap and in the copy's.
    pub items: [u64; 2],
}

const STRIDE: u64 = 0xa0;
const WEAPON_USER: u64 = 0x28;

pub fn game() -> Built {
    let meta = metadata(&NAMES);
    let header = 8 + 12 * 31;
    let s = |t: &str| {
        let strings = &meta[header..];
        let pos = strings
            .windows(t.len() + 1)
            .position(|w| &w[..t.len()] == t.as_bytes() && w[t.len()] == 0)
            .unwrap();
        META + header as u64 + pos as u64
    };
    let typedefs =
        META + u32::from_le_bytes(meta[8 + 12 * 19..8 + 12 * 19 + 4].try_into().unwrap()) as u64;
    let def = |i: usize| typedefs + i as u64 * TYPEDEF_LEN;
    let mut h = Heap {
        h: vec![0u8; 0x10000],
        next: HEAP + 0x200,
    };
    let ks: Vec<u64> = (0..NAMES.len())
        .map(|_| h.alloc(V39.class_len as u64))
        .collect();
    for (i, &k) in ks.iter().enumerate() {
        h.put(HEAP + 8 * i as u64, k);
        h.put(k + V39.name, s(NAMES[i].1));
        h.put(k + V39.namespace, s(NAMES[i].0));
        h.put(k + V39.this, k);
    }
    let [
        frame_k,
        base_k,
        ids_k,
        cdb_k,
        block_k,
        entity_k,
        hit_k,
        info_k,
        fp_k,
        dict_k,
        entry_k,
        string_k,
        runner_k,
        value_k,
        weapon_k,
        fixed_k,
        _fixed_array_k,
        _list_ptr_k,
        ptr_k,
        list_k,
        qbuffer_k,
        heap_k,
    ] = ks[..].try_into().unwrap();
    h.put(frame_k + V39.parent, base_k);
    for k in [
        cdb_k, block_k, entity_k, hit_k, info_k, fp_k, entry_k, weapon_k, fixed_k, ptr_k, list_k,
        qbuffer_k, heap_k,
    ] {
        h.put(k + V39.parent, value_k);
    }
    for (k, size) in [
        (cdb_k, 0x58),
        (block_k, 0x20),
        (entity_k, 0x18),
        (hit_k, 0x10 + STRIDE as u32),
        (info_k, 0x18),
        (weapon_k, 0x10 + WEAPON_USER as u32),
        (fixed_k, 0x10 + 16),
        (ptr_k, 0x14),
        (list_k, 0x24),
        (qbuffer_k, 0x1c),
        (heap_k, 0x58),
    ] {
        h.put32(k + V39.instance_size, size);
    }
    // Types: data, then attributes and the element type.
    let ty = |h: &mut Heap, data: u64, bits: u32| {
        let t = h.alloc(16);
        h.put(t, data);
        h.put32(t + 8, bits);
        t
    };
    let statik = (FIELD_ATTRIBUTE_STATIC as u32) | (0x12 << 16);
    let t_int = ty(&mut h, 0, 0x08 << 16);
    let t_long = ty(&mut h, 0, 0x0a << 16);
    let t_ref = ty(&mut h, 0, 0x12 << 16);
    let t_static = ty(&mut h, 0, statik);
    let t_string = ty(&mut h, 0, 0x0e << 16);
    let t_fp = ty(&mut h, def(8), 0x11 << 16);
    let t_block = ty(&mut h, def(4), 0x11 << 16);
    let t_entity = ty(&mut h, def(5), 0x11 << 16);
    let t_block_ptr = ty(&mut h, t_block, 0x0f << 16);
    let t_entity_ptr = ty(&mut h, t_entity, 0x0f << 16);
    let t_byte = ty(&mut h, 0, 0x05 << 16);
    let t_fixed = ty(&mut h, def(15), 0x11 << 16);
    let t_ptr = ty(&mut h, def(18), 0x11 << 16);
    let t_qbuffer = ty(&mut h, def(20), 0x11 << 16);
    let t_heap = ty(&mut h, def(21), 0x11 << 16);
    let t_heap_ptr = ty(&mut h, t_heap, 0x0f << 16);
    // `Generic<int>`: an Il2CppGenericClass {type, class_inst} and the instance's arguments.
    let generic = |h: &mut Heap, def: u64| {
        let base = ty(h, def, 0x11 << 16);
        let argv = h.alloc(8);
        h.put(argv, t_int);
        let inst = h.alloc(16);
        h.put32(inst, 1);
        h.put(inst + 8, argv);
        let g = h.alloc(16);
        h.put(g, base);
        h.put(g + 8, inst);
        ty(h, g, 0x15 << 16)
    };
    let t_fixed_array = generic(&mut h, def(16));
    let t_list_ptr = generic(&mut h, def(17));
    let methods = |h: &mut Heap, k: u64, ms: &[(&str, u64)]| {
        let at = h.alloc(8 * ms.len() as u64);
        h.put(k + V39.methods, at);
        h.h[(k + V39.method_count - HEAP) as usize] = ms.len() as u8;
        for (i, (n, ret)) in ms.iter().enumerate() {
            let m = h.alloc(V39.method_len as u64);
            let n = h.cstr(n);
            h.put(m + V39.m_name, n);
            h.put(m + V39.m_klass, k);
            h.put(m + V39.m_return, *ret);
            h.put(at + 8 * i as u64, m);
        }
    };
    methods(
        &mut h,
        weapon_k,
        &[
            ("get_weapons", t_fixed_array),
            ("get_items", t_list_ptr),
            ("get_empty", t_list_ptr),
        ],
    );
    for (k, i) in [(hit_k, 6), (info_k, 7), (fp_k, 8), (weapon_k, 14)] {
        h.put(k + V39.byval_arg, def(i));
        h.put32(k + V39.byval_arg + 8, 0x11 << 16);
    }
    let fields = |h: &mut Heap, k: u64, fs: &[(&str, u64, u32)]| {
        let at = h.alloc((fs.len() * FIELD_LEN) as u64);
        h.put(k + V39.fields, at);
        h.h[(k + V39.field_count - HEAP) as usize] = fs.len() as u8;
        for (i, (n, t, off)) in fs.iter().enumerate() {
            let f = at + (i * FIELD_LEN) as u64;
            let n = h.cstr(n);
            h.put(f, n);
            h.put(f + 8, *t);
            h.put(f + 16, k);
            h.put32(f + 24, *off);
        }
    };
    fields(&mut h, frame_k, &[("Number", t_int, 0x1c)]);
    fields(
        &mut h,
        base_k,
        &[
            ("_componentBuffers", t_long, 0x58),
            ("_componentBuffersLength", t_int, 0x60),
            ("_heap", t_heap_ptr, 0x68),
        ],
    );
    fields(
        &mut h,
        weapon_k,
        &[
            ("_weapons_", t_fixed, 0x10),
            ("itemsPtr", t_ptr, 0x20),
            ("emptyPtr", t_ptr, 0x24),
        ],
    );
    fields(&mut h, fixed_k, &[("FixedElementField", t_byte, 0x10)]);
    fields(&mut h, ptr_k, &[("Offset", t_int, 0x10)]);
    fields(
        &mut h,
        list_k,
        &[("_count", t_int, 0x10), ("_items", t_qbuffer, 0x14)],
    );
    fields(
        &mut h,
        qbuffer_k,
        &[
            ("Length", t_int, 0x10),
            ("Stride", t_int, 0x14),
            ("Ptr", t_ptr, 0x18),
        ],
    );
    fields(&mut h, heap_k, &[("_memory", t_long, 0x50)]);
    fields(&mut h, ids_k, &[("_reverseStringLookup", t_static, 0x30)]);
    fields(
        &mut h,
        cdb_k,
        &[
            ("_count", t_int, 0x14),
            ("_stride", t_int, 0x1c),
            ("_blocksList", t_block_ptr, 0x28),
            ("_blockCapacity", t_int, 0x38),
            ("_sparse", t_long, 0x48),
            ("_sparseCapacity", t_int, 0x50),
        ],
    );
    fields(
        &mut h,
        block_k,
        &[
            ("PackedHandles", t_entity_ptr, 0x10),
            ("PackedData", t_long, 0x18),
        ],
    );
    fields(
        &mut h,
        entity_k,
        &[("Index", t_int, 0x10), ("Version", t_int, 0x14)],
    );
    fields(
        &mut h,
        hit_k,
        &[("currentHealth", t_fp, 0x60), ("maxHealth", t_fp, 0x80)],
    );
    fields(&mut h, info_k, &[("level", t_int, 0x10)]);
    fields(&mut h, fp_k, &[("RawValue", t_long, 0x10)]);
    fields(
        &mut h,
        dict_k,
        &[
            ("_buckets", t_ref, 0x10),
            ("_entries", t_ref, 0x18),
            ("_count", t_int, 0x20),
            ("_freeList", t_int, 0x24),
            ("_freeCount", t_int, 0x28),
            ("_version", t_int, 0x2c),
            ("_comparer", t_ref, 0x30),
        ],
    );
    fields(
        &mut h,
        entry_k,
        &[
            ("hashCode", t_int, 0x10),
            ("next", t_int, 0x14),
            ("key", t_string, 0x18),
            ("value", t_int, 0x20),
        ],
    );
    fields(
        &mut h,
        runner_k,
        &[("Frame", t_static, 0), ("Decoy", t_static, 8)],
    );

    // Type ids: Hittable 1, PlayerInfo 2, Empty 3 (no entities), WeaponUser 4.
    let ids = [
        ("Hittable", 1u32),
        ("PlayerInfo", 2),
        ("Empty", 3),
        ("WeaponUser", 4),
    ];
    let array_k = h.alloc(V39.class_len as u64);
    let arr_name = h.cstr("Entry[]");
    h.put(array_k + V39.name, arr_name);
    h.put(array_k + V39.this, array_k);
    h.put(array_k + V39.element_class, entry_k);
    h.put32(array_k + V39.element_size, 24);
    let entries = h.alloc(0x20 + 24 * ids.len() as u64);
    h.put(entries, array_k);
    h.put(entries + 0x18, ids.len() as u64);
    for (i, (name, id)) in ids.iter().enumerate() {
        let e = entries + 0x20 + 24 * i as u64;
        let name = h.string(string_k, name);
        h.put32(e + 4, u32::MAX);
        h.put(e + 8, name);
        h.put32(e + 16, *id);
    }
    let buckets = h.alloc(0x20 + 4 * ids.len() as u64);
    h.put(buckets + 0x18, ids.len() as u64);
    let dict = h.alloc(0x38);
    h.put(dict, dict_k);
    h.put(dict + 0x10, buckets);
    h.put(dict + 0x18, entries);
    h.put32(dict + 0x20, ids.len() as u32);
    h.put32(dict + 0x24, u32::MAX);
    let id_statics = h.alloc(0x38);
    h.put(ids_k + V39.static_fields, id_statics);
    h.put(id_statics + 0x30, dict);

    let (buffers, hittable, weapon_user) = storage(&mut h);
    // A copy of the frame (Quantum keeps one per tick), with its own storage, that no
    // path reaches.
    let (copy_buffers, copy, copy_weapon_user) = storage(&mut h);
    let (heap, items) = frame_heap(&mut h);
    let (copy_heap, copy_items) = frame_heap(&mut h);
    let other = h.alloc(0x70);
    h.put(other, frame_k);
    h.put(other + 0x58, copy_buffers);
    h.put32(other + 0x60, 5);
    h.put(other + 0x68, copy_heap);

    let frame = h.alloc(0x70);
    h.put(frame, frame_k);
    h.put(frame + 0x58, buffers);
    h.put32(frame + 0x60, 5);
    h.put(frame + 0x68, heap);
    let decoy = h.alloc(0x68);
    h.put(decoy, runner_k);
    h.put(decoy + 0x58, buffers);
    h.put32(decoy + 0x60, 4);
    let statics = h.alloc(0x10);
    h.put(runner_k + V39.static_fields, statics);
    h.put(statics, frame);
    h.put(statics + 8, decoy);

    let mut data = vec![0u8; 0x1000];
    data[0x18..0x20].copy_from_slice(&HEAP.to_le_bytes());
    let mut image = pe(0x1000, 0x1000);
    image.extend(data);
    let mem = FakeMemory::new()
        .with_file(
            META,
            meta,
            "/g/Game_Data/il2cpp_data/Metadata/global-metadata.dat",
        )
        .with_file(GA, image, "/g/GameAssembly.dll")
        .with_region(HEAP, h.h);
    let ga = Module {
        name: "GameAssembly.dll".into(),
        path: "/g/GameAssembly.dll".into(),
        start: GA,
        end: GA + 0x2000,
        image: true,
    };
    Built {
        mem,
        ga,
        hittable,
        copy,
        weapon_user: [weapon_user, copy_weapon_user],
        items: [items, copy_items],
    }
}

/// A frame's heap: the `Heap` struct, and its memory holding the `items` list (a
/// `QListInternal` at offset 0x10, its elements at 0x40); the struct and the elements.
fn frame_heap(h: &mut Heap) -> (u64, u64) {
    let memory = h.alloc(0x100);
    h.put32(memory + 0x10, 3);
    h.put32(memory + 0x14, 4);
    h.put32(memory + 0x18, 4);
    h.put32(memory + 0x1c, 0x40);
    for (i, v) in [11, 22, 33].into_iter().enumerate() {
        h.put32(memory + 0x40 + 4 * i as u64, v);
    }
    let heap = h.alloc(0x48);
    h.put(heap + 0x40, memory);
    (heap, memory + 0x40)
}

/// The component storage: one ComponentDataBuffer (0x48 bytes) per type id; its address,
/// Hittable's (entity, data) pairs and entity 4's WeaponUser.
fn storage(h: &mut Heap) -> (u64, Vec<(u64, u64)>, u64) {
    let buffers = h.alloc(5 * 0x48);
    // (type id, stride, block capacity, entities by place from 1)
    let storages: [(u32, u64, u64, &[u64]); 3] = [
        (1, STRIDE, 2, &[7, 4, 9]),
        (2, 8, 128, &[4]),
        (4, WEAPON_USER, 128, &[4]),
    ];
    let mut hittable = Vec::new();
    let mut weapon_user = 0;
    for (id, stride, cap, ents) in storages {
        let b = buffers + 0x48 * id as u64;
        let count = ents.len() as u64 + 1;
        let nblocks = count.div_ceil(cap);
        let blocks = h.alloc(16 * nblocks);
        let sparse = h.alloc(2 * 16);
        for blk in 0..nblocks {
            let handles = h.alloc(8 * cap + stride * cap);
            h.put(blocks + 16 * blk, handles);
            h.put(blocks + 16 * blk + 8, handles + 8 * cap);
        }
        for (d, &e) in std::iter::once(&0).chain(ents).enumerate() {
            let d = d as u64;
            let blk = blocks + 16 * (d / cap);
            let handles = u64::from_le_bytes(
                h.h[(blk - HEAP) as usize..(blk - HEAP) as usize + 8]
                    .try_into()
                    .unwrap(),
            );
            h.put32(handles + 8 * (d % cap), e as u32);
            if d == 0 {
                continue;
            }
            let i = (sparse + 2 * e - HEAP) as usize;
            h.h[i..i + 2].copy_from_slice(&(d as u16).to_le_bytes());
            let data = handles + 8 * cap + stride * (d % cap);
            if id == 1 {
                h.put(data + 0x50, 10 * e * 65536);
                h.put(data + 0x70, 100 * 65536);
                hittable.push((e, data));
            }
            if id == 4 {
                for i in 0..4 {
                    h.put32(data + 4 * i, i as u32 + 1);
                }
                h.put32(data + 0x10, 0x10);
                weapon_user = data;
            }
        }
        h.put32(b + 0x4, count as u32);
        h.put32(b + 0xc, stride as u32);
        h.put32(b + 0x14, id);
        h.put(b + 0x18, blocks);
        h.put32(b + 0x28, cap as u32);
        h.put(b + 0x38, sparse);
        h.put32(b + 0x40, 16);
    }
    // Empty: only place 0.
    let empty = buffers + 0x48 * 3;
    let eb = h.alloc(16);
    let eh = h.alloc(16);
    h.put(eb, eh);
    h.put(eb + 8, eh + 8);
    h.put32(empty + 0x4, 1);
    h.put32(empty + 0xc, 8);
    h.put(empty + 0x18, eb);
    h.put32(empty + 0x28, 1);

    (buffers, hittable, weapon_user)
}
