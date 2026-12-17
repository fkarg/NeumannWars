/* LD_PRELOAD shim: bind every outgoing IPv4 TCP socket to the source address in
   NW_BIND_ADDR (for example 127.0.0.12) before connect(), so that each bot reaches a
   NewtonWars server on 127.0.0.1 from its own address. The server exempts only the exact
   strings 127.0.0.1, ::ffff:127.0.0.1 and ::1 from its rate limit and admin checks, so bots
   bound this way play under remote rules, one address each.
   Build: gcc -shared -fPIC -O2 -o bindshim.so bindshim.c -ldl */
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <dlfcn.h>
#include <netinet/in.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>

int connect(int fd, const struct sockaddr *addr, socklen_t len)
{
   static int (*real_connect)(int, const struct sockaddr *, socklen_t);
   const char *bind_addr = getenv("NW_BIND_ADDR");
   if(!real_connect)
   {
      real_connect = (int (*)(int, const struct sockaddr *, socklen_t))dlsym(RTLD_NEXT, "connect");
   }
   if(bind_addr && addr && addr->sa_family == AF_INET)
   {
      struct sockaddr_in local;
      memset(&local, 0, sizeof local);
      local.sin_family = AF_INET;
      local.sin_port = 0;
      if(inet_pton(AF_INET, bind_addr, &local.sin_addr) == 1)
      {
         /* a socket that is already bound keeps its address (bind fails with EINVAL) */
         bind(fd, (struct sockaddr *)&local, sizeof local);
      }
   }
   return real_connect(fd, addr, len);
}
