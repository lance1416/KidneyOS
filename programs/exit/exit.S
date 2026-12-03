.intel_syntax noprefix

# The smallest assembly program: exits with 0.
.global _start
_start:
        xchg bx, bx # a Bochs magic breakpoint
        mov eax, 0x1 # exit
        xor edi, edi
        int 0x80

        # `exit` doesn't return.
loop:
        jmp loop
