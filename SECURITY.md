# Security

Reze opens files that other people made: scripts, GLB, FBX, USD, `.blend` and pictures. A file that makes Reze crash, hang, use endless memory, or read or write outside its folders is a security problem, and we want to know.

**Report it privately.** On GitHub, open the **Security** tab and choose **Report a vulnerability**. Please do not open a public issue for it. Add the smallest file that shows the problem and the output of `reze --version`.

Only the newest `main` gets fixes. Reze is a small, young project, so an answer can take some days.

`reze serve --listen` and `reze mcp` do what they are asked, including writing files. Keep them on your own computer, and do not open their port to a network.
