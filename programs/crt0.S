.intel_syntax noprefix

# The entry point of the C programs: calls main(argc, argv, envp), and exits
# with its result. The kernel puts the arguments on the stack.
.global _start
_start:
        xor ebp, ebp # the end of the frame pointer chain
        mov rdi, [rsp] # argc
        lea rsi, [rsp + 8] # argv
        lea rdx, [rsi + 8 * rdi + 8] # envp, after argv and its null
        call main
        mov edi, eax
        call exit

.section .note.GNU-stack, "", @progbits
