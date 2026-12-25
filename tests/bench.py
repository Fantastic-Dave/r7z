#!/usr/bin/env python3
"""Compare with the original: bench.py <r7z> <7zz> <text file> <binary file>
Runs alternate; the best of each is reported. Needs Linux."""
import os, resource, subprocess, sys, tempfile, time
