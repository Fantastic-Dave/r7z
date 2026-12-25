// Makes MPQ archives with StormLib, and writes down what StormLib reads back.
// Build: g++ -O2 -I<StormLib>/src mk_mpq.cpp libstorm.a -lz -lbz2 -o mk_mpq
// Usage: mk_mpq <folder>
#include "StormLib.h"
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>
typedef std::vector<unsigned char> Buf;
static void put(const std::string &p, const Buf &b) {
    FILE *f = fopen(p.c_str(), "wb");
    fwrite(b.data(), 1, b.size(), f);
    fclose(f);
}
static void le(Buf &b, unsigned v, int n) { while (n--) { b.push_back(v & 255); v >>= 8; } }
static Buf wave(int ch, int n) {
    Buf b, d;
    for (int i = 0; i < n; i++)
        for (int c = 0; c < ch; c++) le(d, (int)(9000 * sin(i * (0.02 + c * 0.013)) + (i * 7919 % 301)) & 0xffff, 2);
    for (char c : std::string("RIFF")) b.push_back(c);
    le(b, 36 + d.size(), 4);
    for (char c : std::string("WAVEfmt ")) b.push_back(c);
    le(b, 16, 4); le(b, 1, 2); le(b, ch, 2); le(b, 22050, 4); le(b, 22050 * 2 * ch, 4); le(b, 2 * ch, 2); le(b, 16, 2);
    for (char c : std::string("data")) b.push_back(c);
    le(b, d.size(), 4);
    b.insert(b.end(), d.begin(), d.end());
    return b;
}
int main(int, char **a) {
    std::string dir = a[1];
    Buf text, noise, zeros(30000, 0);
    unsigned r = 1;
    for (int i = 0; i < 4000; i++) for (char c : "line " + std::to_string(i * i % 977) + " of a map script\n") text.push_back(c);
    for (int i = 0; i < 20000; i++) { r = r * 1103515245 + 12345; noise.push_back(r >> 16); }
    for (int i = 0; i < 30000; i += 700) zeros[i] = i / 700 + 1;
    put(dir + "/t", text); put(dir + "/n", noise); put(dir + "/z", zeros); put(dir + "/m", wave(1, 9000)); put(dir + "/s", wave(2, 9000));
    put(dir + "/e", Buf());
    struct M { const char *name, *src; DWORD flags, first, next; } modes[] = {
        {"stored.txt", "t", 0, 0, 0},
        {"dir\\implode.txt", "t", MPQ_FILE_IMPLODE, 0, 0},
        {"dir\\implode.bin", "n", MPQ_FILE_IMPLODE, 0, 0},
        {"zlib.txt", "t", MPQ_FILE_COMPRESS, 2, 2},
        {"pkware.txt", "t", MPQ_FILE_COMPRESS, 8, 8},
        {"bzip2.txt", "t", MPQ_FILE_COMPRESS, 0x10, 0x10},
        {"lzma.txt", "t", MPQ_FILE_COMPRESS, 0x12, 0x12},
        {"sparse.bin", "z", MPQ_FILE_COMPRESS, 0x20, 0x20},
        {"sparse zlib.bin", "z", MPQ_FILE_COMPRESS, 0x22, 0x22},
        {"sparse bzip2.bin", "z", MPQ_FILE_COMPRESS, 0x30, 0x30},
        {"huff.txt", "t", MPQ_FILE_COMPRESS, 1, 1},
        {"mono.wav", "m", MPQ_FILE_COMPRESS, 8, 0x41},
        {"stereo.wav", "s", MPQ_FILE_COMPRESS, 8, 0x81},
        {"adpcm.wav", "m", MPQ_FILE_COMPRESS, 8, 0x40},
        {"noise.bin", "n", MPQ_FILE_COMPRESS, 2, 2},
        {"enc\\stored.txt", "t", MPQ_FILE_ENCRYPTED, 0, 0},
        {"enc\\zlib.txt", "t", MPQ_FILE_COMPRESS | MPQ_FILE_ENCRYPTED, 2, 2},
        {"enc\\fix.txt", "t", MPQ_FILE_COMPRESS | MPQ_FILE_ENCRYPTED | MPQ_FILE_FIX_KEY, 2, 2},
        {"enc\\implode.txt", "t", MPQ_FILE_IMPLODE | MPQ_FILE_ENCRYPTED | MPQ_FILE_FIX_KEY, 0, 0},
        {"unit.txt", "t", MPQ_FILE_COMPRESS | MPQ_FILE_SINGLE_UNIT, 2, 2},
        {"unit enc.txt", "t", MPQ_FILE_COMPRESS | MPQ_FILE_SINGLE_UNIT | MPQ_FILE_ENCRYPTED | MPQ_FILE_FIX_KEY, 2, 2},
        {"crc.txt", "t", MPQ_FILE_COMPRESS | MPQ_FILE_SECTOR_CRC, 2, 2},
        {"empty.txt", "e", MPQ_FILE_COMPRESS, 2, 2},
    };
    for (int v = 0; v < 4; v++)
        for (int list = 0; list < 2; list++) {
            std::string p = dir + "/v" + std::to_string(v + 1) + (list ? "" : "-nolist") + ".mpq";
            remove(p.c_str());
            HANDLE h;
            SFILE_CREATE_MPQ c = {sizeof c, (DWORD)v};
            c.dwFileFlags1 = c.dwFileFlags2 = list ? MPQ_FILE_DEFAULT_INTERNAL : 0;
            c.dwAttrFlags = list ? MPQ_ATTRIBUTE_ALL : 0;
            c.dwSectorSize = v == 3 ? 0x4000 : 0x1000;
            c.dwRawChunkSize = v == 3 ? 0x4000 : 0;
            c.dwMaxFileCount = 64;
            if (!SFileCreateArchive2(p.c_str(), &c, &h)) { puts("create"); return 1; }
            for (auto &m : modes)
                if (!SFileAddFileEx(h, (dir + "/" + m.src).c_str(), m.name, m.flags, m.first, m.next)) printf("add %s %u\n", m.name, SErrGetLastError());
            SFileCloseArchive(h);
            if (!SFileOpenArchive(p.c_str(), 0, 0, &h)) { puts("open"); return 1; }
            FILE *w = fopen((p + ".want").c_str(), "wb");
            for (auto &m : modes) {
                HANDLE f;
                if (!SFileOpenFileEx(h, m.name, 0, &f)) { printf("no %s\n", m.name); continue; }
                Buf b(SFileGetFileSize(f, 0));
                DWORD n = 0;
                if (!b.empty() && !SFileReadFile(f, b.data(), b.size(), &n, 0)) { SFileCloseFile(f); continue; }  // Not allowed in this version
                SFileCloseFile(f);
                unsigned long long hash = 0xcbf29ce484222325ull;
                for (unsigned char c : b) hash = (hash ^ c) * 0x100000001b3ull;
                fprintf(w, "%016llx %zu %s\n", hash, b.size(), m.name);
            }
            fclose(w);
            SFileCloseArchive(h);
        }
    for (const char *n : {"t", "n", "z", "m", "s", "e"}) remove((dir + "/" + n).c_str());
}
