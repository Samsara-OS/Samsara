/* A weak main satisfies crt1.o when c_link_args are reused for shared
 * libraries and modules; a real executable's strong main wins. */
int __attribute__((weak)) main(int argc, char **argv)
{
    (void)argc; (void)argv;
    return 0;
}
