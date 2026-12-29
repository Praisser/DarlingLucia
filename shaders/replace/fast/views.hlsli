// SPDX-License-Identifier: GPL-3.0-or-later
//
// How the programs here find the views of the title's tables (../README.md, "Descriptors"). A program
// opens each view once, at its start, and declares `cbuffer UserData` with the tables in ud[1] first.

#ifndef LARP_FAST_VIEWS_INCLUDED
#define LARP_FAST_VIEWS_INCLUDED

#include "../view_heap_layout.hlsli"

ByteAddressBuffer lists : register(t252, space1);
ByteAddressBuffer shifts : register(t253, space1);

// The byte offset of a raw load stays below the end of what a view can show, as in the translation.
#define LAST_BYTE 0x7fffffc0u

// The dword of a table's descriptor in its list, and the view's heap slot.
uint Entry(uint table, uint entry) { return lists.Load(((ud[1][table] >> 5) + entry) << 2); }
uint Slot(uint table, uint entry) { return min(Entry(table, entry), NULL_SLOT); }

// The bytes of a buffer or constant view: in the view of the title's heap, or in a view of their own.
struct Words
{
    ByteAddressBuffer bytes;
    uint by;
    uint Load(uint o) { return bytes.Load(min(by + o, LAST_BYTE)); }
    uint2 Load2(uint o) { return bytes.Load2(min(by + o, LAST_BYTE)); }
    uint3 Load3(uint o) { return bytes.Load3(min(by + o, LAST_BYTE)); }
    uint4 Load4(uint o) { return bytes.Load4(min(by + o, LAST_BYTE)); }
    uint4 RowBits(uint row) { return Load4(row << 4); }
    float4 Row(uint row) { return asfloat(Load4(row << 4)); }
};

// A buffer view: one of its own begins up to 12 bytes early, as `shifts` says.
Words OpenWords(uint table, uint entry)
{
    uint e = Entry(table, entry);
    bool inner = (e >> 31) != 0;
    Words w;
    w.bytes = ResourceDescriptorHeap[inner ? HEAP_VIEW_SLOT : min(e, NULL_SLOT)];
    w.by = inner ? e << 4 : shifts.Load(min(e, NULL_SLOT) << 2);
    return w;
}

// A constant view: one of its own begins at its first byte.
Words OpenRows(uint table, uint entry)
{
    uint e = Entry(table, entry);
    bool inner = (e >> 31) != 0;
    Words w;
    w.bytes = ResourceDescriptorHeap[inner ? HEAP_VIEW_SLOT : min(e, NULL_SLOT)];
    w.by = inner ? e << 4 : 0u;
    return w;
}

#endif
