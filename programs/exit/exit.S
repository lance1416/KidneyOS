.intel_syntax noprefix

# The smallest assembly program: exits with 0.
.global _start
_start:
        xchg bx, bx # a Bochs magic breakpoint
        mov eax, 60 # exit
        xor edi, edi
        syscall

        # `exit` doesn't return.
loop:
        jmp loop
